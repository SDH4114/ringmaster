//! What is there: MCP servers in the agents' configuration files and the
//! skills in their folders. It only reads. Values of environment variables
//! and headers stay in `Def`; what the screen and scripts get (`Server`)
//! has their names only.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The agents whose configuration is known here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Agent {
    Claude,
    Codex,
    OpenCode,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::OpenCode];

    /// Its command.
    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::OpenCode => "opencode",
        }
    }

    pub fn name(self) -> String {
        crate::agents::display_name(self.id())
    }
}

/// Where a server counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// In all projects of this person.
    User,
    /// In this project, for this person (Claude Code only).
    Local,
    /// In this project, in a file others get with it.
    Project,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::User, Scope::Local, Scope::Project];

    pub fn word(self) -> &'static str {
        match self {
            Scope::User => "all projects",
            Scope::Local => "this project, only you",
            Scope::Project => "this project, shared",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Local => "local",
            Scope::Project => "project",
        }
    }
}

/// The folders and files everything is read from.
#[derive(Clone, Debug)]
pub struct Places {
    pub home: PathBuf,
    pub claude: PathBuf,
    pub claude_json: PathBuf,
    pub codex: PathBuf,
    pub opencode: PathBuf,
    pub plugins: PathBuf,
    /// The project's top folder; None in the home folder.
    pub project: Option<PathBuf>,
    /// What Claude Code files a project under: its main checkout.
    pub main: Option<PathBuf>,
}

impl Places {
    pub fn real(here: &Path) -> Places {
        let home = dirs::home_dir().unwrap_or_default();
        let set = |name: &str| std::env::var_os(name).filter(|d| !d.is_empty());
        let claude = crate::daemon::integration::claude_dir();
        let config = set("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
        Places {
            claude_json: match set("CLAUDE_CONFIG_DIR") {
                Some(_) => claude.join(".claude.json"),
                None => home.join(".claude.json"),
            },
            claude,
            codex: crate::daemon::integration::codex_dir(),
            opencode: config.join("opencode"),
            plugins: crate::daemon::plugins::dir(),
            project: None,
            main: None,
            home,
        }
        .at(here)
    }

    /// The same for the project that holds `here`.
    pub fn at(mut self, here: &Path) -> Places {
        let real = |p: &Path| p.canonicalize().unwrap_or(p.to_path_buf());
        let top = crate::worktree::toplevel(here).ok();
        let top = real(&top.unwrap_or(here.to_path_buf()));
        self.project = (top != real(&self.home) && top != Path::new("/")).then_some(top);
        self.main = self.project.as_ref().map(|p| {
            let main = crate::worktree::main_checkout(p);
            real(&main.unwrap_or(p.clone()))
        });
        self
    }

    pub fn short(&self, p: &Path) -> String {
        match p.strip_prefix(&self.home) {
            Ok(d) if d.as_os_str().is_empty() => "~".into(),
            Ok(d) => format!("~/{}", d.display()),
            Err(_) => p.display().to_string(),
        }
    }

    /// The files an agent has servers of a scope in.
    fn files(&self, agent: Agent, scope: Scope) -> Vec<PathBuf> {
        let names = ["opencode.json", "opencode.jsonc"];
        let p = self.project.as_ref();
        match (agent, scope) {
            (Agent::Claude, Scope::User) => vec![self.claude_json.clone()],
            (Agent::Claude, Scope::Local) => {
                p.map(|_| self.claude_json.clone()).into_iter().collect()
            }
            (Agent::Claude, Scope::Project) => p.map(|p| p.join(".mcp.json")).into_iter().collect(),
            (Agent::Codex, Scope::User) => vec![self.codex.join("config.toml")],
            (Agent::Codex, Scope::Project) => p
                .map(|p| p.join(".codex/config.toml"))
                // The home folder's own is the one above.
                .filter(|f| *f != self.codex.join("config.toml"))
                .into_iter()
                .collect(),
            (Agent::OpenCode, Scope::User) => names.map(|n| self.opencode.join(n)).into(),
            (Agent::OpenCode, Scope::Project) => {
                let dirs = p.map(|p| [p.clone(), p.join(".opencode")]);
                let dirs = dirs.into_iter().flatten();
                dirs.flat_map(|d| names.map(|n| d.join(n))).collect()
            }
            (_, Scope::Local) => Vec::new(),
        }
    }

    /// The file a new server of this scope goes to.
    pub fn file(&self, agent: Agent, scope: Scope) -> Option<PathBuf> {
        let all = self.files(agent, scope);
        let there = all.iter().find(|f| f.exists());
        there.or(all.first()).cloned()
    }
}

/// How a server is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A program the agent starts.
    Command,
    /// An address (streamable HTTP).
    Http,
    /// Another kind, by the agent's name for it.
    Other(String),
}

/// A server with its secrets. No Debug: they must not get into a log.
#[derive(Clone)]
pub struct Def {
    pub kind: Kind,
    pub command: Vec<String>,
    pub url: String,
    pub env: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    /// Its other settings, by name.
    pub rest: Vec<String>,
}

impl Def {
    /// Everything of it that must not be shown.
    pub fn secrets(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .env
            .iter()
            .chain(&self.headers)
            .map(|(_, v)| v.clone())
            .collect();
        // "Bearer x": the token alone, too.
        let words: Vec<String> = self
            .headers
            .iter()
            .flat_map(|(_, v)| v.split_whitespace().map(String::from))
            .collect();
        all.extend(words);
        let masked = mask_args(&self.command);
        let hidden = self.command.iter().zip(&masked).filter(|(a, m)| a != m);
        for (a, _) in hidden {
            all.push(a.clone());
            // `NAME=value`: the value alone, too.
            all.extend(a.split_once(['=', ':']).map(|(_, v)| v.trim().to_string()));
        }
        if mask_url(&self.url) != self.url {
            all.push(self.url.clone());
        }
        all.retain(|s| s.len() > 3);
        // A longer one first, else a part of it would be left.
        all.sort_by_key(|s| std::cmp::Reverse(s.len()));
        all.dedup();
        all
    }

    /// Whether a value is filled in by the agent (`${NAME}`, `{env:NAME}`).
    fn filled_in(&self) -> bool {
        let values = self.env.iter().chain(&self.headers).map(|(_, v)| v);
        let mut all = values.chain(&self.command).chain([&self.url]);
        all.any(|v| v.contains("${") || v.contains("{env:") || v.contains("{file:"))
    }

    pub fn show(&self) -> Shown {
        let names = |l: &[(String, String)]| l.iter().map(|(k, _)| k.clone()).collect();
        Shown {
            kind: self.kind.clone(),
            address: match self.kind {
                Kind::Command => line(&mask_args(&self.command)),
                _ => mask_url(&self.url),
            },
            env: names(&self.env),
            headers: names(&self.headers),
            rest: self.rest.clone(),
            filled_in: self.filled_in(),
        }
    }
}

/// What may be seen of a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub kind: Kind,
    /// The command or the address, without what looks like a secret.
    pub address: String,
    pub env: Vec<String>,
    pub headers: Vec<String>,
    pub rest: Vec<String>,
    pub filled_in: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    On,
    Off,
    /// The person hasn't agreed to a project's server yet.
    Asks,
    /// The agent reads it only in a project the person trusts.
    Untrusted,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::On => "on",
            State::Off => "off",
            State::Asks => "waits for your yes",
            State::Untrusted => "project not trusted",
        }
    }
}

/// A server as one agent has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub agent: Agent,
    pub scope: Scope,
    pub file: PathBuf,
    /// Where it stands in the file, from 1.
    pub line: u32,
    pub state: State,
    pub shown: Shown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub file: PathBuf,
    pub text: String,
}

/// JSON with comments and trailing commas, as OpenCode takes it.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = it.next() {
        if quoted {
            out.push(c);
            match c {
                '\\' => out.extend(it.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match (c, it.peek()) {
            ('/', Some('/')) => while it.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                it.next();
                let mut last = ' ';
                for c in it.by_ref() {
                    if c == '\n' {
                        out.push(c);
                    }
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (']' | '}', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.replace_range(kept - 1..kept, " ");
                }
                out.push(c);
            }
            _ => {
                quoted = c == '"';
                out.push(c);
            }
        }
    }
    out
}

/// A file as a value; None when there is none. The error never quotes the
/// file: a secret could stand in that line.
fn read(file: &Path) -> Result<Option<Value>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let ending = file.extension().and_then(|e| e.to_str()).unwrap_or("");
    let v = match ending {
        "toml" => {
            let v: toml::Value = toml::from_str(&text).map_err(|e| {
                let at = e.span().map_or(0, |s| s.start.min(text.len()));
                let line = text.as_bytes()[..at]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count()
                    + 1;
                format!("not valid TOML at line {line}")
            })?;
            serde_json::to_value(v).map_err(|_| "not readable".to_string())?
        }
        _ => {
            // Only OpenCode takes comments.
            let loose = file.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("opencode.")
            });
            let text = if loose { plain_json(&text) } else { text };
            serde_json::from_str(&text)
                .map_err(|e| format!("not valid JSON at line {}", e.line()))?
        }
    };
    match v {
        Value::Object(_) => Ok(Some(v)),
        _ => Err("not a list of settings".into()),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    let all = v.as_object().into_iter().flatten();
    all.map(|(k, v)| (k.clone(), text(v))).collect()
}

fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(text).collect()
}

/// An agent's own way to write a server down.
fn def(agent: Agent, v: &Value) -> Result<Def, String> {
    let o = v.as_object().ok_or("not a server")?;
    let url = v["url"].as_str().unwrap_or_default().to_string();
    let said = v["type"].as_str();
    let mut command = Vec::new();
    let known: &[&str];
    let (env, headers);
    match agent {
        Agent::Claude | Agent::Codex => {
            command.extend(v["command"].as_str().map(String::from));
            command.extend(list(&v["args"]));
            env = "env";
            headers = match agent {
                Agent::Claude => "headers",
                _ => "http_headers",
            };
            known = &["type", "url", "command", "args", "enabled"];
        }
        Agent::OpenCode => {
            command = list(&v["command"]);
            (env, headers) = ("environment", "headers");
            known = &["type", "url", "command", "enabled", "disabled"];
        }
    }
    let kind = match (said, url.is_empty()) {
        (Some("sse" | "ws"), _) => Kind::Other(said.unwrap_or_default().into()),
        (_, false) => Kind::Http,
        _ => Kind::Command,
    };
    if kind == Kind::Command && command.is_empty() {
        return Err("neither a command nor an address".into());
    }
    let rest = o.iter().filter(|(k, v)| {
        let empty = v.as_object().is_some_and(|o| o.is_empty())
            || v.as_array().is_some_and(|a| a.is_empty())
            || v.is_null();
        !known.contains(&k.as_str()) && *k != env && *k != headers && !empty
    });
    Ok(Def {
        kind,
        command,
        url,
        env: pairs(&v[env]),
        headers: pairs(&v[headers]),
        rest: rest.map(|(k, _)| k.clone()).collect(),
    })
}

/// The servers a file has for a scope.
fn listed<'a>(
    places: &Places,
    agent: Agent,
    scope: Scope,
    v: &'a Value,
) -> Vec<(&'a String, &'a Value)> {
    let of = |v: &'a Value| v.as_object().into_iter().flatten().collect::<Vec<_>>();
    match (agent, scope) {
        (Agent::Claude, Scope::Local) => of(&project_entry(places, v)["mcpServers"]),
        (Agent::Claude, _) => of(&v["mcpServers"]),
        (Agent::Codex, _) => of(&v["mcp_servers"]),
        (Agent::OpenCode, _) => {
            // The older form has them right under `mcp`; OpenCode 2 reads
            // both.
            let mut all = of(&v["mcp"]);
            all.retain(|(_, v)| v["type"].is_string());
            all.extend(of(&v["mcp"]["servers"]));
            all
        }
    }
}

/// What Claude Code keeps about the project.
fn project_entry<'a>(places: &Places, claude_json: &'a Value) -> &'a Value {
    let main = places.main.as_ref().and_then(|p| p.to_str());
    &claude_json["projects"][main.unwrap_or("")]
}

/// Which of Claude Code's servers the person turned off, and which of the
/// project's they agreed to.
#[derive(Default)]
struct Choices {
    off: Vec<String>,
    refused: Vec<String>,
    agreed: Vec<String>,
    all: bool,
}

impl Choices {
    fn load(places: &Places) -> Choices {
        let mut c = Choices::default();
        let json = read(&places.claude_json).ok().flatten().unwrap_or_default();
        let entry = project_entry(places, &json);
        c.off = list(&entry["disabledMcpServers"]);
        let mut take = |v: &Value, may_agree: bool| {
            c.refused.extend(list(&v["disabledMcpjsonServers"]));
            if may_agree {
                c.agreed.extend(list(&v["enabledMcpjsonServers"]));
                c.all |= v["enableAllProjectMcpServers"] == true;
            }
        };
        take(entry, true);
        let trusted = entry["hasTrustDialogAccepted"] == true;
        let mut files = vec![(places.claude.join("settings.json"), true)];
        for p in places.project.iter() {
            // A project can't agree to its own servers before it is trusted.
            files.push((p.join(".claude/settings.json"), trusted));
            files.push((p.join(".claude/settings.local.json"), trusted));
        }
        for (f, may_agree) in files {
            if let Ok(Some(v)) = read(&f) {
                take(&v, may_agree);
            }
        }
        c
    }

    fn state(&self, name: &str, scope: Scope) -> State {
        let has = |l: &[String]| l.iter().any(|n| n == name);
        match scope {
            _ if has(&self.off) => State::Off,
            Scope::Project if has(&self.refused) => State::Off,
            Scope::Project if !self.all && !has(&self.agreed) => State::Asks,
            _ => State::On,
        }
    }
}

/// Whether Codex takes the project's own configuration.
fn codex_trusts(places: &Places) -> bool {
    let v = read(&places.codex.join("config.toml")).ok().flatten();
    let v = v.unwrap_or_default();
    let of = |p: &Option<PathBuf>| {
        let p = p.as_ref().and_then(|p| p.to_str()).unwrap_or("");
        v["projects"][p]["trust_level"] == "trusted"
    };
    of(&places.project) || of(&places.main)
}

/// The line that names a server.
fn line_of(text: &str, name: &str) -> u32 {
    let json = format!("\"{name}\"");
    let toml = [
        format!("mcp_servers.{name}]"),
        format!("mcp_servers.{json}]"),
    ];
    let at = text.lines().position(|l| {
        l.trim_start().starts_with(&json) || toml.iter().any(|t| l.contains(t.as_str()))
    });
    at.map_or(1, |i| i as u32 + 1)
}

/// The servers of the agents for this project, by name, and the files that
/// can't be read. Nothing is started.
pub fn servers(places: &Places) -> (Vec<Server>, Vec<Problem>) {
    let choices = Choices::load(places);
    let trusted = codex_trusts(places);
    let mut out = Vec::new();
    let mut bad: Vec<Problem> = Vec::new();
    for agent in Agent::ALL {
        for scope in Scope::ALL {
            for file in places.files(agent, scope) {
                let v = match read(&file) {
                    Ok(Some(v)) => v,
                    Ok(None) => continue,
                    Err(text) => {
                        let p = Problem { file, text };
                        if !bad.contains(&p) {
                            bad.push(p);
                        }
                        continue;
                    }
                };
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                for (name, v) in listed(places, agent, scope, &v) {
                    let shown = match def(agent, v) {
                        Ok(d) => d.show(),
                        Err(e) => {
                            let text = format!("{name}: {e}");
                            bad.push(Problem {
                                file: file.clone(),
                                text,
                            });
                            continue;
                        }
                    };
                    let off = v["enabled"] == false || v["disabled"] == true;
                    let state = match agent {
                        Agent::Claude => choices.state(name, scope),
                        _ if off => State::Off,
                        Agent::Codex if scope == Scope::Project && !trusted => State::Untrusted,
                        _ => State::On,
                    };
                    out.push(Server {
                        name: name.clone(),
                        agent,
                        scope,
                        line: line_of(&text, name),
                        file: file.clone(),
                        state,
                        shown,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let key = |s: &Server| (s.name.to_lowercase(), s.name.clone(), s.agent, s.scope);
        key(a).cmp(&key(b))
    });
    (out, bad)
}

/// One server with its secrets, for writing it down somewhere else.
pub fn find(places: &Places, agent: Agent, scope: Scope, name: &str) -> Result<Def, String> {
    for file in places.files(agent, scope) {
        let v = read(&file).map_err(|e| format!("{}: {e}", places.short(&file)))?;
        let Some(v) = v else { continue };
        let all = listed(places, agent, scope, &v);
        if let Some((_, v)) = all.into_iter().find(|(n, _)| *n == name) {
            return def(agent, v);
        }
    }
    Err(format!("{name} isn't there any more"))
}

/// Why the files of an agent can't be changed now.
pub fn broken(places: &Places, agent: Agent) -> Option<String> {
    let all = Scope::ALL.into_iter().flat_map(|s| places.files(agent, s));
    all.into_iter()
        .find_map(|f| read(&f).err().map(|e| format!("{}: {e}", places.short(&f))))
}

// ── What must not be shown ──────────────────────────────────────────────

pub const HIDDEN: &str = "…";

/// Whether a name is one a secret goes by.
fn secret_name(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "pass",
        "auth",
        "credential",
        "cookie",
    ]
    .iter()
    .any(|w| n.contains(w))
}

/// Whether a word looks like a token.
fn secret_word(w: &str) -> bool {
    const STARTS: [&str; 12] = [
        "sk-",
        "sk_",
        "pk_",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "AIza",
        "eyJ",
    ];
    if STARTS.iter().any(|s| w.starts_with(s)) && w.len() > 10 {
        return true;
    }
    let plain = w
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-=+".contains(c));
    let digits = w.chars().filter(char::is_ascii_digit).count();
    w.len() >= 24 && plain && digits >= 3 && w.chars().any(|c| c.is_ascii_alphabetic())
}

/// An address without its user, the values after `?` and parts that look
/// like a token.
pub fn mask_url(url: &str) -> String {
    let (url, end) = match url.split_once('#') {
        Some((u, _)) => (u, "#…"),
        None => (url, ""),
    };
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let (scheme, rest) = path.split_once("://").unwrap_or(("", path));
    let (host, tail) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let host = match host.rsplit_once('@') {
        Some((_, h)) => format!("{HIDDEN}@{h}"),
        None => host.to_string(),
    };
    let tail: Vec<&str> = tail
        .split('/')
        .map(|p| if secret_word(p) { HIDDEN } else { p })
        .collect();
    let mut out = match scheme {
        "" => host,
        s => format!("{s}://{host}"),
    };
    out.push_str(&tail.join("/"));
    if !query.is_empty() {
        let names = query.split('&').map(|p| match p.split_once('=') {
            Some((k, _)) => format!("{k}={HIDDEN}"),
            None => HIDDEN.to_string(),
        });
        out.push_str(&format!("?{}", names.collect::<Vec<_>>().join("&")));
    }
    out + end
}

/// A command's words without what looks like a secret: some servers take
/// their key as an argument.
pub fn mask_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    // What the option before says about this word.
    let (mut hide, mut pair) = (false, false);
    for a in args {
        let (was_hide, was_pair) = (std::mem::take(&mut hide), std::mem::take(&mut pair));
        if was_pair {
            // `-e NAME=value`, `--header "Name: value"`.
            let cut = a.find(['=', ':']);
            out.push(cut.map_or(a.clone(), |i| format!("{}{HIDDEN}", &a[..=i])));
            continue;
        }
        if was_hide && !a.starts_with('-') {
            out.push(HIDDEN.into());
            continue;
        }
        let option = a.starts_with('-') && !a.contains(char::is_whitespace);
        if option && !a.contains('=') {
            pair = matches!(a.as_str(), "-e" | "--env" | "-H" | "--header");
            hide = !pair && secret_name(a);
            out.push(a.clone());
            continue;
        }
        if a.contains(char::is_whitespace) {
            // A line for a shell: word by word.
            let words: Vec<String> = a.split_whitespace().map(String::from).collect();
            out.push(mask_args(&words).join(" "));
            continue;
        }
        out.push(mask_word(a));
    }
    out
}

fn mask_word(a: &str) -> String {
    if a.contains("://") {
        // Also `--url=https://…`.
        let at = a.find("://").unwrap_or(0);
        let from = a[..at].rfind('=').map_or(0, |i| i + 1);
        return format!("{}{}", &a[..from], mask_url(&a[from..]));
    }
    if let Some((k, v)) = a.split_once('=') {
        let env = !k.is_empty()
            && k.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if env || secret_name(k) || secret_word(v) {
            return format!("{k}={HIDDEN}");
        }
    }
    match secret_word(a) {
        true => HIDDEN.into(),
        false => a.to_string(),
    }
}

/// Words as they would be typed.
fn line(words: &[String]) -> String {
    let quoted = words.iter().map(|w| {
        let plain = |c: char| !c.is_whitespace() && !"'\"\\$`&|;<>()".contains(c);
        match !w.is_empty() && w.chars().all(plain) {
            true => w.clone(),
            false => crate::quickcmd::quote(w),
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

// ── Skills ──────────────────────────────────────────────────────────────

/// A folder a skill is in, or a link to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub dir: PathBuf,
    pub link: bool,
    pub project: bool,
    /// Who reads this folder.
    pub agents: Vec<Agent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    /// The folder itself, behind the links.
    pub key: PathBuf,
    pub name: String,
    pub about: String,
    /// Ringmaster's own.
    pub ours: bool,
    /// Codex has it turned off.
    pub codex_off: bool,
    pub problem: Option<String>,
    pub places: Vec<Place>,
}

impl Skill {
    pub fn agents(&self) -> Vec<Agent> {
        let mut all: Vec<Agent> = self.places.iter().flat_map(|p| p.agents.clone()).collect();
        all.sort();
        all.dedup();
        all
    }
}

/// The folders with skills: who reads them, and whether they are a
/// project's.
fn skill_roots(places: &Places) -> Vec<(PathBuf, bool, Vec<Agent>)> {
    use Agent::*;
    let mut all = vec![
        (places.claude.join("skills"), false, vec![Claude]),
        (places.home.join(".claude/skills"), false, vec![OpenCode]),
        (
            places.home.join(".agents/skills"),
            false,
            vec![Codex, OpenCode],
        ),
        (places.codex.join("skills"), false, vec![Codex]),
        (PathBuf::from("/etc/codex/skills"), false, vec![Codex]),
        (places.opencode.join("skills"), false, vec![OpenCode]),
    ];
    for p in places.project.iter() {
        all.extend([
            (p.join(".claude/skills"), true, vec![Claude, OpenCode]),
            (p.join(".agents/skills"), true, vec![Codex, OpenCode]),
            (p.join(".codex/skills"), true, vec![Codex]),
            (p.join(".opencode/skills"), true, vec![OpenCode]),
        ]);
    }
    // The same folder by two ways is one.
    let mut out: Vec<(PathBuf, bool, Vec<Agent>)> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for (dir, project, agents) in all {
        let Ok(real) = dir.canonicalize() else {
            continue;
        };
        match seen.iter().position(|s| *s == real) {
            Some(i) => {
                let more = agents.into_iter().filter(|a| !out[i].2.contains(a));
                let more: Vec<Agent> = more.collect();
                out[i].2.extend(more);
                out[i].2.sort();
            }
            None => {
                seen.push(real);
                out.push((dir, project, agents));
            }
        }
    }
    out
}

/// The folder a copy for an agent goes to.
pub fn skill_folder(places: &Places, agent: Agent, project: bool) -> Option<PathBuf> {
    let p = places.project.as_ref();
    match (agent, project) {
        (Agent::Claude, false) => Some(places.claude.join("skills")),
        (Agent::Codex, false) => Some(places.home.join(".agents/skills")),
        (Agent::OpenCode, false) => Some(places.opencode.join("skills")),
        (Agent::Claude, true) => p.map(|p| p.join(".claude/skills")),
        (Agent::Codex, true) => p.map(|p| p.join(".agents/skills")),
        (Agent::OpenCode, true) => p.map(|p| p.join(".opencode/skills")),
    }
}

/// `name` and `description` of a SKILL.md, and the first line of its text.
pub fn front(text: &str) -> (Option<String>, Option<String>, Option<String>) {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut body = text;
    if lines.next().map(str::trim_end) == Some("---")
        && let Some(end) = text.match_indices("\n---").find(|(i, _)| {
            let rest = &text[i + 4..];
            rest.is_empty() || rest.starts_with(['\n', '\r'])
        })
    {
        body = &text[end.0 + 4..];
        let mut key = String::new();
        for l in text[3..end.0].lines() {
            if l.trim().is_empty() || l.trim_start().starts_with('#') {
                continue;
            }
            if !l.starts_with(char::is_whitespace)
                && let Some((k, v)) = l.split_once(':')
            {
                key = k.trim().to_string();
                // `>` and `|` say that the text comes below.
                let v = v.trim();
                let v = if v.starts_with(['>', '|']) { "" } else { v };
                fields.insert(key.clone(), v.to_string());
            } else if let Some(v) = fields.get_mut(&key) {
                if !v.is_empty() {
                    v.push(' ');
                }
                v.push_str(l.trim());
            }
        }
    }
    let mut take = |k: &str| {
        let v = fields.remove(k)?;
        let v = match v.as_bytes() {
            [b'"', .., b'"'] => v[1..v.len() - 1]
                .replace("\\\"", "\"")
                .replace("\\\\", "\\"),
            [b'\'', .., b'\''] => v[1..v.len() - 1].replace("''", "'"),
            _ => v,
        };
        (!v.is_empty()).then_some(v)
    };
    let first = body.lines().map(|l| l.trim_start_matches('#').trim());
    let first = first.filter(|l| !l.is_empty()).map(String::from).next();
    (take("name"), take("description"), first)
}

/// Whether Codex's settings turn a skill off; the last entry about it counts.
fn codex_off(config: &Value, name: &str, places: &[Place]) -> bool {
    let entries = config["skills"]["config"].as_array().into_iter().flatten();
    let mut about = entries.filter(|e| {
        let path = e["path"].as_str().map(Path::new);
        let here = path.is_some_and(|p| places.iter().any(|d| d.dir.join("SKILL.md") == p));
        here || e["name"].as_str() == Some(name)
    });
    about.next_back().is_some_and(|e| e["enabled"] == false)
}

/// The skills of the person and of the project, by name.
pub fn skills(places: &Places) -> (Vec<Skill>, Vec<Problem>) {
    let mut all: BTreeMap<PathBuf, Skill> = BTreeMap::new();
    let mut bad = Vec::new();
    for (root, project, agents) in skill_roots(places) {
        let entries = match std::fs::read_dir(&root) {
            Ok(e) => e,
            Err(e) => {
                bad.push(Problem {
                    file: root,
                    text: e.to_string(),
                });
                continue;
            }
        };
        for e in entries.flatten() {
            let dir = e.path();
            let folder = e.file_name().to_string_lossy().into_owned();
            // `.system`, `.trash`: the agents' own.
            if folder.starts_with('.') {
                continue;
            }
            let link = dir.is_symlink();
            let Ok(key) = dir.canonicalize() else {
                bad.push(Problem {
                    file: dir,
                    text: "a link to nothing".into(),
                });
                continue;
            };
            let place = Place {
                dir: dir.clone(),
                link,
                project,
                agents: agents.clone(),
            };
            if let Some(s) = all.get_mut(&key) {
                s.places.push(place);
                continue;
            }
            let text = match std::fs::read(dir.join("SKILL.md")) {
                Ok(t) => String::from_utf8_lossy(&t).into_owned(),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    bad.push(Problem {
                        file: dir,
                        text: e.to_string(),
                    });
                    continue;
                }
                // Not a skill.
                Err(_) => continue,
            };
            let (name, about, first) = front(&text);
            let missing: Vec<&str> = [("name", &name), ("description", &about)]
                .iter()
                .filter(|(_, v)| v.is_none())
                .map(|(k, _)| *k)
                .collect();
            let problem = (!missing.is_empty()).then(|| {
                format!(
                    "SKILL.md has no {}: Codex needs it",
                    missing.join(" and no ")
                )
            });
            let ours = crate::daemon::integration::SKILLS
                .iter()
                .any(|(n, _)| *n == folder);
            let skill = Skill {
                key: key.clone(),
                name: name.unwrap_or(folder),
                about: about.or(first).unwrap_or_default(),
                ours,
                codex_off: false,
                problem,
                places: vec![place],
            };
            all.insert(key, skill);
        }
    }
    let config = read(&places.codex.join("config.toml")).ok().flatten();
    let config = config.unwrap_or_default();
    let mut out: Vec<Skill> = all.into_values().collect();
    for s in &mut out {
        s.codex_off = codex_off(&config, &s.name, &s.places);
        if !s.agents().contains(&Agent::Codex) {
            s.problem = None;
        }
    }
    out.sort_by_key(|s| (s.name.to_lowercase(), s.key.clone()));
    (out, bad)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A home and a project in a folder of their own.
    pub fn bench(name: &str) -> Places {
        let base = std::env::temp_dir().join(format!("ring-ext-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let (home, app) = (base.join("home"), base.join("app"));
        for d in [&home, &app] {
            std::fs::create_dir_all(d).unwrap();
        }
        Places {
            claude: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            codex: home.join(".codex"),
            opencode: home.join(".config/opencode"),
            plugins: home.join(".config/ringmaster/plugins"),
            project: Some(app.clone()),
            main: Some(app),
            home,
        }
    }

    pub fn write(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    pub fn clean(p: &Places) {
        let _ = std::fs::remove_dir_all(p.home.parent().unwrap());
    }

    fn args(s: &str) -> Vec<String> {
        s.split('|').map(String::from).collect()
    }

    fn full(name: &str) -> Places {
        let p = bench(name);
        let app = p.main.clone().unwrap();
        write(
            &p.claude_json,
            &format!(
                r#"{{"mcpServers": {{
  "files": {{"type": "stdio", "command": "npx", "args": ["-y", "files"], "env": {{"API_KEY": "hush-1"}}}},
  "off": {{"command": "x"}}
}}, "projects": {{"{}": {{
  "mcpServers": {{"mine": {{"type": "http", "url": "https://u:hush-2@h.io/m?k=hush-3", "headers": {{"X-Key": "hush-4"}}}}}},
  "disabledMcpServers": ["off"], "enabledMcpjsonServers": ["yes"], "disabledMcpjsonServers": ["no"]
}}}}}}"#,
                app.display()
            ),
        );
        write(
            &app.join(".mcp.json"),
            r#"{"mcpServers": {"yes": {"command": "a"}, "no": {"command": "b"}, "new": {"type": "sse", "url": "https://h.io/s"}}}"#,
        );
        write(
            &p.codex.join("config.toml"),
            "model = \"m\"\n[mcp_servers.files]\ncommand = \"npx\"\nargs = [\"files\"]\n\
             startup_timeout_sec = 9\n[mcp_servers.files.env]\nAPI_KEY = \"hush-5\"\n\
             [mcp_servers.web]\nurl = \"https://h.io/m\"\nenabled = false\n\
             bearer_token_env_var = \"TOK\"\n",
        );
        write(
            &app.join(".codex/config.toml"),
            "[mcp_servers.team]\ncommand = \"t\"\n",
        );
        write(
            &p.opencode.join("opencode.jsonc"),
            r#"{ // mine
  "mcp": {
    "old": {"type": "local", "command": ["o", "--x"], "enabled": false},
    /* new form */ "servers": {
      "files": {"type": "remote", "url": "https://h.io/files", "headers": {"A": "hush-6"},},
    },
  }
}"#,
        );
        p
    }

    #[test]
    fn servers_of_every_agent_without_their_secrets() {
        let p = full("servers");
        let (all, bad) = servers(&p);
        assert_eq!(bad, []);
        let told: Vec<String> = all
            .iter()
            .map(|s| {
                let (a, sc) = (s.agent.id(), s.scope.id());
                format!(
                    "{} {a} {sc} {} | {}",
                    s.name,
                    s.state.word(),
                    s.shown.address
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                "files claude user on | npx -y files",
                "files codex user on | npx files",
                "files opencode user on | https://h.io/files",
                "mine claude local on | https://…@h.io/m?k=…",
                "new claude project waits for your yes | https://h.io/s",
                "no claude project off | b",
                "off claude user off | x",
                "old opencode user off | o --x",
                "team codex project project not trusted | t",
                "web codex user off | https://h.io/m",
                "yes claude project on | a",
            ]
        );
        let files = &all[0];
        assert_eq!(
            (files.shown.env.as_slice(), files.line),
            (&["API_KEY".into()][..], 2)
        );
        assert_eq!(all[1].line, 2);
        assert_eq!(all[1].shown.rest, ["startup_timeout_sec"]);
        assert_eq!(all[9].shown.rest, ["bearer_token_env_var"]);
        assert_eq!(all[4].shown.kind, Kind::Other("sse".into()));
        assert!(!format!("{all:?}").contains("hush"));
        // Asked for by name it is all there.
        let d = find(&p, Agent::Claude, Scope::User, "files").ok().unwrap();
        assert_eq!(d.env, [("API_KEY".to_string(), "hush-1".to_string())]);
        assert!(find(&p, Agent::Claude, Scope::Project, "files").is_err());
        // The project is trusted.
        let config = p.codex.join("config.toml");
        let mut text = std::fs::read_to_string(&config).unwrap();
        let app = p.main.as_ref().unwrap().display();
        text.push_str(&format!(
            "[projects.\"{app}\"]\ntrust_level = \"trusted\"\n"
        ));
        write(&config, &text);
        let team = servers(&p)
            .0
            .into_iter()
            .find(|s| s.name == "team")
            .unwrap();
        assert_eq!(team.state, State::On);
        clean(&p);
    }

    #[test]
    fn a_broken_file_is_a_problem_and_hides_nothing_else() {
        let p = full("broken");
        write(
            &p.claude_json,
            "{\"mcpServers\": {\"a\": {\"env\": {\"K\": \"hush\"}\n",
        );
        write(&p.codex.join("config.toml"), "ok = 1\ntoken = hush\n");
        let (all, bad) = servers(&p);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert_eq!(bad[0].file, p.claude_json);
        assert!(bad[0].text.starts_with("not valid JSON at line"));
        assert_eq!(bad[1].text, "not valid TOML at line 2");
        assert!(!format!("{bad:?}").contains("hush"));
        assert!(all.iter().any(|s| s.name == "old"));
        assert!(
            broken(&p, Agent::Codex)
                .unwrap()
                .contains("config.toml: not valid")
        );
        assert_eq!(broken(&p, Agent::OpenCode), None);
        // A server that is none.
        write(
            &p.claude_json,
            r#"{"mcpServers": {"a": 1, "b": {}, "c": {"command": "c"}}}"#,
        );
        let (all, bad) = servers(&p);
        assert_eq!(bad[0].text, "a: not a server");
        assert_eq!(bad[1].text, "b: neither a command nor an address");
        assert!(all.iter().any(|s| s.name == "c"));
        clean(&p);
    }

    #[test]
    fn comments_go_out_of_json_and_strings_stay() {
        let v: Value = serde_json::from_str(&plain_json(
            "{\"a\": \"http://x // no\", // yes\n\"b\": [1, 2,], /* , */ \"c\": \"\\\"/*\",\n}",
        ))
        .unwrap();
        assert_eq!(v["a"], "http://x // no");
        assert_eq!(v["b"][1], 2);
        assert_eq!(v["c"], "\"/*");
    }

    #[test]
    fn secrets_in_a_command_or_an_address_are_hidden() {
        for (a, want) in [
            (
                "npx|-y|@scope/server-sequential-thinking",
                "npx -y @scope/server-sequential-thinking",
            ),
            ("x|--api-key|hush|--port|80", "x --api-key … --port 80"),
            ("x|--api-key=hush|--dir=/a", "x --api-key=… --dir=/a"),
            (
                "docker|run|-e|A=hush|-e|B|img",
                "docker run -e A=… -e B img",
            ),
            (
                "npx|mcp-remote|https://h.io/m|--header|Authorization: Bearer hush",
                "npx mcp-remote https://h.io/m --header Authorization:…",
            ),
            (
                "sh|-c|TOKEN=hush exec run --x",
                "sh -c 'TOKEN=… exec run --x'",
            ),
            ("x|ghp_hush12345678901234567", "x …"),
            ("x|--url=https://h.io/?t=hush", "x --url=https://h.io/?t=…"),
        ] {
            assert_eq!(line(&mask_args(&args(a))), want);
        }
        for (a, want) in [
            ("https://h.io/mcp", "https://h.io/mcp"),
            (
                "https://me:hush@h.io:80/m?a=1&hush#x",
                "https://…@h.io:80/m?a=…&…#…",
            ),
            (
                "https://h.io/s/Zm9vYmFy0123456789hushhush/mcp",
                "https://h.io/s/…/mcp",
            ),
        ] {
            assert_eq!(mask_url(a), want);
        }
    }

    #[test]
    fn reads_the_head_of_a_skill() {
        let some = |s: &str| Some(s.to_string());
        let f = |t: &str| {
            let (n, d, _) = front(t);
            (n, d)
        };
        assert_eq!(
            f("---\nname: a\ndescription: Does it: well\n---\n# T\n"),
            (some("a"), some("Does it: well"))
        );
        assert_eq!(
            f("---\nname: 'it''s'\ndescription: \"say \\\"x\\\"\"\n---"),
            (some("it's"), some("say \"x\""))
        );
        assert_eq!(
            f("---\r\ndescription: >-\r\n  One\r\n  two\r\nmetadata:\r\n  name: no\r\n---\r\n"),
            (None, some("One two"))
        );
        assert_eq!(front("\n# Title\ntext").2, some("Title"));
        assert_eq!(f("---\nname: never closed\n"), (None, None));
    }

    #[test]
    fn a_skill_behind_links_is_one_skill() {
        let p = bench("skills");
        let app = p.main.clone().unwrap();
        let real = p.home.join(".agents/skills/draw");
        write(
            &real.join("SKILL.md"),
            "---\nname: draw\ndescription: Draws\n---\n",
        );
        std::fs::create_dir_all(p.claude.join("skills")).unwrap();
        let link = p.claude.join("skills/draw");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::os::unix::fs::symlink("/nowhere/x", p.claude.join("skills/gone")).unwrap();
        write(&p.claude.join("skills/.trash/old/SKILL.md"), "x");
        write(
            &p.claude.join("skills/ringmaster-theme/SKILL.md"),
            "---\nname: ringmaster-theme\ndescription: T\n---\n",
        );
        write(&app.join(".agents/skills/half/SKILL.md"), "Just text\n");
        write(&app.join(".agents/skills/notes/README.md"), "no skill");
        write(
            &p.codex.join("config.toml"),
            &format!(
                "[[skills.config]]\npath = \"{}/SKILL.md\"\nenabled = false\n",
                real.display()
            ),
        );
        let (all, bad) = skills(&p);
        let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["draw", "half", "ringmaster-theme"]);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].text, "a link to nothing");
        let draw = &all[0];
        assert_eq!(draw.agents(), Agent::ALL);
        assert_eq!(draw.places.len(), 2);
        assert!(draw.places[0].link && !draw.places[1].link && draw.codex_off && !draw.ours);
        assert_eq!(draw.about, "Draws");
        assert_eq!(all[1].about, "Just text");
        assert!(all[1].places[0].project && all[1].problem.is_some());
        assert!(all[2].ours && all[2].problem.is_none());
        clean(&p);
    }

    #[test]
    fn a_folder_two_agents_share_through_a_link_counts_once() {
        let p = bench("shared");
        write(
            &p.home.join(".agents/skills/a/SKILL.md"),
            "---\nname: a\ndescription: b\n---\n",
        );
        std::fs::create_dir_all(&p.claude).unwrap();
        std::os::unix::fs::symlink(p.home.join(".agents/skills"), p.claude.join("skills")).unwrap();
        let (all, _) = skills(&p);
        assert_eq!((all.len(), all[0].places.len()), (1, 1));
        assert_eq!(all[0].agents(), Agent::ALL);
        clean(&p);
    }
}
