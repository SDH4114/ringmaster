//! What changes something: servers through the agents' own commands, skill
//! folders, Ringmaster's plugins. Each looks again right before it acts and
//! does nothing to a configuration that can't be read.

use super::look::{self, Agent, Def, Kind, Places, Scope, Shown};
use crate::daemon::plugins::{self, Manifest};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How the agents' programs are started.
#[derive(Clone)]
pub struct Tools {
    /// The login shell's PATH.
    pub path: Option<String>,
    pub limit: Duration,
    /// For tests: their own homes.
    pub env: Vec<(String, String)>,
}

impl Default for Tools {
    fn default() -> Tools {
        Tools {
            path: None,
            limit: Duration::from_secs(60),
            env: Vec::new(),
        }
    }
}

impl Tools {
    fn find(&self, program: &str) -> Option<PathBuf> {
        let own = std::env::var("PATH").ok();
        let path = self.path.clone().or(own)?;
        std::env::split_paths(&path)
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    }

    /// Runs a program and returns what it said. An error is its last words
    /// without `secrets`.
    fn run(
        &self,
        program: &str,
        args: &[String],
        input: Option<String>,
        cwd: &Path,
        secrets: &[String],
    ) -> Result<String, String> {
        use crate::agenttask::{OUTPUT_GRACE, collect, kill_group, wait_unreaped};
        let exe = self
            .find(program)
            .ok_or(format!("{program} isn't installed"))?;
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .current_dir(cwd)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(match input {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = &self.path {
            cmd.env("PATH", p);
        }
        let mut child = crate::procs::own_session(&mut cmd)
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        if let (Some(text), Some(mut to)) = (input, child.stdin.take()) {
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = to.write_all(text.as_bytes());
            });
        }
        let out = collect(child.stdout.take(), Some(256 * 1024));
        let err = collect(child.stderr.take(), Some(64 * 1024));
        let done = wait_unreaped(&child, self.limit);
        kill_group(&child);
        let _ = child.wait();
        let text = |c: crate::agenttask::Collected| {
            String::from_utf8_lossy(&c.finish(OUTPUT_GRACE, None)).into_owned()
        };
        let (out, err) = (text(out), text(err));
        match done? {
            Some(true) => Ok(out),
            Some(false) => {
                let all = format!("{out}\n{err}");
                let last = all.lines().rev().map(str::trim).find(|l| !l.is_empty());
                let last = scrub(last.unwrap_or("it failed"), secrets);
                Err(format!("{program}: {last}"))
            }
            None => Err(format!(
                "{program}: no answer in {} s",
                self.limit.as_secs()
            )),
        }
    }
}

/// Text without these values.
fn scrub(text: &str, secrets: &[String]) -> String {
    let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
    for s in secrets {
        text = text.replace(s.as_str(), look::HIDDEN);
    }
    text
}

/// Why an agent can't have this server there; None: it can.
pub fn refusal(agent: Agent, scope: Scope, s: &Shown) -> Option<String> {
    let who = agent.name();
    match (agent, scope) {
        (Agent::Codex, Scope::Local | Scope::Project) => {
            return Some("codex mcp add writes only for all projects".into());
        }
        (Agent::OpenCode, Scope::Local) => {
            return Some("OpenCode has no servers for one project and only you".into());
        }
        _ => {}
    }
    if let Kind::Other(k) = &s.kind
        && agent != Agent::Claude
    {
        return Some(format!("{who} may not know servers of the kind {k}"));
    }
    if agent == Agent::Codex && !s.headers.is_empty() {
        let names = s.headers.join(", ");
        return Some(format!("codex mcp add takes no headers ({names})"));
    }
    None
}

/// The same for a copy: also what the other agent would read differently.
pub fn copy_refusal(from: Agent, to: Agent, scope: Scope, s: &Shown) -> Option<String> {
    if let Some(why) = refusal(to, scope, s) {
        return Some(why);
    }
    if from == to {
        return None;
    }
    if s.filled_in {
        let who = to.name();
        return Some(format!(
            "it has values {} fills in itself, {who} doesn't",
            from.name()
        ));
    }
    // Without these it would be another server.
    const NEEDED: [&str; 6] = [
        "cwd",
        "env_vars",
        "bearer_token_env_var",
        "env_http_headers",
        "headersHelper",
        "http_headers_helper",
    ];
    let lost: Vec<&str> = s
        .rest
        .iter()
        .map(String::as_str)
        .filter(|r| NEEDED.contains(r))
        .collect();
    (!lost.is_empty()).then(|| format!("a copy would lose {}", lost.join(", ")))
}

pub fn name_problem(name: &str) -> Option<&'static str> {
    // What all three take.
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    if name.is_empty() {
        return Some("It needs a name");
    }
    if name.starts_with('-') || !name.chars().all(ok) {
        return Some("A name has letters, digits, - and _");
    }
    None
}

fn has(places: &Places, agent: Agent, scope: Scope, name: &str) -> bool {
    let all = look::servers(places).0;
    all.iter()
        .any(|s| (s.agent, s.scope, s.name.as_str()) == (agent, scope, name))
}

/// Where the agent's command runs: that says which project it is about.
fn folder(places: &Places) -> &Path {
    places.project.as_deref().unwrap_or(&places.home)
}

/// Gives an agent a server, through its own command.
pub fn add(
    places: &Places,
    tools: &Tools,
    agent: Agent,
    scope: Scope,
    name: &str,
    d: &Def,
) -> Result<(), String> {
    if let Some(why) = name_problem(name) {
        return Err(why.into());
    }
    if let Some(why) = refusal(agent, scope, &d.show()) {
        return Err(why);
    }
    if scope != Scope::User && places.project.is_none() {
        return Err("There is no project here".into());
    }
    if let Some(e) = look::broken(places, agent) {
        return Err(format!("{e}; nothing changed"));
    }
    // Codex and OpenCode would write over it without a word.
    if has(places, agent, scope, name) {
        return Err(format!("it has a server {name} there already"));
    }
    let word = |s: &str| s.to_string();
    let mut args = vec![word("mcp")];
    let mut input = None;
    let command = d.kind == Kind::Command;
    let map = |l: &[(String, String)]| -> serde_json::Value {
        let all = l.iter().map(|(k, v)| (k.clone(), v.clone().into()));
        serde_json::Value::Object(all.collect())
    };
    let each = |flag: &str, l: &[(String, String)], args: &mut Vec<String>| {
        for (k, v) in l {
            args.extend([word(flag), format!("{k}={v}")]);
        }
    };
    match agent {
        // Its values go in through stdin: arguments can be seen by others.
        Agent::Claude => {
            let v = match &d.kind {
                Kind::Command => serde_json::json!({
                    "type": "stdio",
                    "command": d.command[0],
                    "args": d.command[1..],
                    "env": map(&d.env),
                }),
                kind => serde_json::json!({
                    "type": match kind {
                        Kind::Other(k) => k.as_str(),
                        _ => "http",
                    },
                    "url": d.url,
                    "headers": map(&d.headers),
                }),
            };
            args.extend(["add-json", "-s", scope.id(), name, "-"].map(word));
            input = Some(v.to_string());
        }
        Agent::Codex => {
            args.extend(["add", name].map(word));
            if command {
                each("--env", &d.env, &mut args);
                args.push(word("--"));
                args.extend(d.command.iter().cloned());
            } else {
                args.extend([word("--url"), d.url.clone()]);
            }
        }
        Agent::OpenCode => {
            args.push(word("add"));
            args.extend((scope == Scope::User).then(|| word("--global")));
            if command {
                each("--env", &d.env, &mut args);
                args.extend([word(name), word("--")]);
                args.extend(d.command.iter().cloned());
            } else {
                each("--header", &d.headers, &mut args);
                args.extend([word("--url"), d.url.clone(), word(name)]);
            }
        }
    }
    let ran = tools.run(agent.id(), &args, input, folder(places), &d.secrets());
    // The file tells whether it worked: Codex may stop at a sign-in after
    // it wrote the server down.
    match (has(places, agent, scope, name), ran) {
        (true, _) => Ok(()),
        (false, Err(e)) => Err(e),
        (false, Ok(_)) => Err(format!("{} didn't write it down", agent.id())),
    }
}

/// Whether the agent has a command that takes a server away.
pub fn removable(agent: Agent, scope: Scope) -> Result<(), &'static str> {
    match (agent, scope) {
        (Agent::OpenCode, _) => Err("OpenCode has no command to remove a server: open the file"),
        (Agent::Codex, Scope::Local | Scope::Project) => {
            Err("codex mcp remove knows only servers for all projects: open the file")
        }
        _ => Ok(()),
    }
}

pub fn remove(
    places: &Places,
    tools: &Tools,
    agent: Agent,
    scope: Scope,
    name: &str,
) -> Result<(), String> {
    removable(agent, scope)?;
    if let Some(e) = look::broken(places, agent) {
        return Err(format!("{e}; nothing changed"));
    }
    let secrets = look::find(places, agent, scope, name)?.secrets();
    let mut args = vec!["mcp", "remove"];
    if agent == Agent::Claude {
        args.extend(["-s", scope.id()]);
    }
    args.extend(["--", name]);
    let args: Vec<String> = args.into_iter().map(String::from).collect();
    let ran = tools.run(agent.id(), &args, None, folder(places), &secrets);
    match (has(places, agent, scope, name), ran) {
        (false, _) => Ok(()),
        (true, Err(e)) => Err(e),
        (true, Ok(_)) => Err(format!("{} left it there", agent.id())),
    }
}

/// Whether the agent's command can look at one server.
pub fn checkable(agent: Agent) -> bool {
    agent != Agent::OpenCode
}

/// What the agent's own command says about a server. Claude Code starts it
/// for that.
pub fn check(
    places: &Places,
    tools: &Tools,
    agent: Agent,
    scope: Scope,
    name: &str,
) -> Result<String, String> {
    if name.starts_with('-') {
        return Err("Its name looks like an option".into());
    }
    let secrets = look::find(places, agent, scope, name)?.secrets();
    let mut args = vec!["mcp", "get", name];
    if agent == Agent::Codex {
        args.push("--json");
    }
    let args: Vec<String> = args.into_iter().map(String::from).collect();
    let said = tools.run(agent.id(), &args, None, folder(places), &secrets)?;
    match agent {
        // The rest of what it says has the values of variables.
        Agent::Claude => {
            let mut lines = said.lines().map(str::trim);
            let status = lines.find_map(|l| l.strip_prefix("Status:"));
            let status = status.ok_or("claude said nothing about its state")?;
            Ok(format!("Claude Code: {}", scrub(status.trim(), &secrets)))
        }
        _ => {
            let v: serde_json::Value =
                serde_json::from_str(&said).map_err(|_| "codex answered something else")?;
            Ok(match v["enabled"].as_bool() {
                Some(true) => "Codex reads it, on. It connects only in a session".into(),
                Some(false) => "Codex reads it, turned off".into(),
                None => "Codex reads it".into(),
            })
        }
    }
}

/// Splits a command like a shell does, without running anything of it.
pub fn words(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut it = text.chars();
    while let Some(c) = it.next() {
        match c {
            '\'' | '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match it.next() {
                        None => return Err(format!("A {c} is never closed")),
                        Some(e) if e == c => break,
                        Some('\\') if c == '"' => w.extend(it.next()),
                        Some(e) => w.push(e),
                    }
                }
            }
            '\\' => word.get_or_insert_default().extend(it.next()),
            c if c.is_whitespace() => out.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    Ok(out)
}

/// A server from what was typed: a command or an address, and lines of
/// `NAME=value` (for an address `Name: value`).
pub fn typed(address: &str, values: &str) -> Result<Def, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err("It needs a command or an address".into());
    }
    let web = address.starts_with("https://") || address.starts_with("http://");
    let mut pairs = Vec::new();
    for l in values.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let cut = if web { l.find([':', '=']) } else { l.find('=') };
        // Without the line itself: it may be a secret.
        let how = if web { "Name: value" } else { "NAME=value" };
        let cut = cut
            .filter(|i| *i > 0)
            .ok_or(format!("Each line is {how}"))?;
        let (k, v) = (l[..cut].trim(), l[cut + 1..].trim());
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '_' || (web && c == '-');
        if !k.chars().all(fits) {
            return Err(format!("Each line is {how}"));
        }
        pairs.push((k.to_string(), v.to_string()));
    }
    let mut d = Def {
        kind: Kind::Http,
        command: Vec::new(),
        url: String::new(),
        env: Vec::new(),
        headers: Vec::new(),
        rest: Vec::new(),
    };
    if web {
        if address.contains(char::is_whitespace) {
            return Err("An address has no spaces".into());
        }
        (d.url, d.headers) = (address.into(), pairs);
        return Ok(d);
    }
    d.kind = Kind::Command;
    d.command = words(address)?;
    d.env = pairs;
    let first = &d.command[0];
    if first.contains('=') && !first.contains('/') {
        return Err("Variables go into Environment, not before the command".into());
    }
    Ok(d)
}

// ── Skills ──────────────────────────────────────────────────────────────

/// A folder with everything in it. Links are made anew; one that leads out
/// of the folder by a relative way gets the whole path.
fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (a, b) = (e.path(), to.join(e.file_name()));
        let kind = e.file_type()?;
        if kind.is_symlink() {
            let aim = std::fs::read_link(&a)?;
            let out = aim.components().next() == Some(std::path::Component::ParentDir);
            let aim = if out { a.canonicalize()? } else { aim };
            std::os::unix::fs::symlink(aim, &b)?;
        } else if kind.is_dir() {
            if e.file_name() != ".git" {
                copy_folder(&a, &b)?;
            }
        } else if kind.is_file() {
            std::fs::copy(&a, &b)?;
        }
    }
    Ok(())
}

/// Copies a skill's folder to `to`, which must not be there.
pub fn copy_skill(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", to.display());
    if to.is_symlink() || to.exists() {
        return Err(format!("{} exists already", to.display()));
    }
    let real = from
        .canonicalize()
        .map_err(|e| format!("{}: {e}", from.display()))?;
    let root = to.parent().ok_or("There is no folder for it")?;
    std::fs::create_dir_all(root).map_err(failed)?;
    // Whole or not at all; agents skip a name with a dot.
    let half = root.join(format!(".ring-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&half);
    let done = copy_folder(&real, &half).and_then(|()| std::fs::rename(&half, to));
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&half);
    }
    done.map_err(failed)
}

pub type Trash = fn(&Path) -> Result<(), String>;

/// Moves a skill's folder, or only the link to it, to the Trash.
pub fn trash_skill(places: &Places, dir: &Path, trash: Trash) -> Result<(), String> {
    let (all, _) = look::skills(places);
    let known = all.iter().flat_map(|s| &s.places).any(|p| p.dir == dir);
    if !known {
        return Err(format!("{} isn't a skill any more", dir.display()));
    }
    trash(dir)
}

// ── Plugins ─────────────────────────────────────────────────────────────

/// A plugin as the screen shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    /// Its folder's name in the plugins folder.
    pub folder: String,
    pub root: PathBuf,
    /// Where it really is, when that is a link.
    pub link: Option<PathBuf>,
    pub id: String,
    pub name: String,
    pub version: String,
    pub about: String,
    pub on: bool,
    pub adds: Vec<Adds>,
    pub problems: Vec<String>,
}

/// One thing a plugin adds, and the command it runs for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Adds {
    /// action, pane, hook, start
    pub what: &'static str,
    pub title: String,
    pub command: String,
}

fn adds(m: &Manifest) -> Vec<Adds> {
    // The words as they are: what will run must be seen whole.
    let one = |what, title: &str, command: &[String]| Adds {
        what,
        title: title.into(),
        command: command
            .iter()
            .map(|w| match w.contains(char::is_whitespace) || w.is_empty() {
                true => crate::quickcmd::quote(w),
                false => w.clone(),
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    let mut all: Vec<Adds> = Vec::new();
    all.extend(
        m.actions
            .iter()
            .map(|a| one("action", &a.title, &a.command)),
    );
    all.extend(m.panes.iter().map(|p| one("pane", &p.title, &p.command)));
    all.extend(m.events.iter().map(|e| one("hook", &e.on, &e.command)));
    let start = "when the core starts";
    all.extend(m.startup.iter().map(|s| one("start", start, &s.command)));
    all
}

fn described(root: &Path, m: &Manifest, on: bool) -> Plugin {
    Plugin {
        folder: root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        root: root.to_path_buf(),
        link: root
            .is_symlink()
            .then(|| root.canonicalize().ok())
            .flatten(),
        id: m.id.clone(),
        name: m.name.clone(),
        version: m.version.clone(),
        about: m.description.clone(),
        on,
        adds: adds(m),
        problems: plugins::check(root, &plugins::on_path),
    }
}

/// The plugins in `dir`, and what is wrong with the list as a whole.
pub fn installed(dir: &Path) -> (Vec<Plugin>, Vec<look::Problem>) {
    let (all, broken) = plugins::all_in(dir);
    let mut out: Vec<Plugin> = all
        .iter()
        .map(|p| described(&p.root, &p.manifest, p.on))
        .collect();
    let mut bad = Vec::new();
    for (root, text) in broken {
        if root == plugins::off_file(dir) {
            bad.push(look::Problem { file: root, text });
            continue;
        }
        let folder = root.file_name().unwrap_or_default().to_string_lossy();
        out.push(Plugin {
            folder: folder.to_string(),
            link: root
                .is_symlink()
                .then(|| root.canonicalize().ok())
                .flatten(),
            id: String::new(),
            name: folder.to_string(),
            version: String::new(),
            about: String::new(),
            on: false,
            adds: Vec::new(),
            problems: vec![text],
            root,
        });
    }
    (out, bad)
}

/// A plugin somebody wants to add. Nothing of it has run.
pub struct Incoming {
    pub plugin: Plugin,
    /// What was typed.
    pub from: String,
    /// A clone that goes away again if it isn't added.
    clone: Option<PathBuf>,
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if let Some(d) = &self.clone {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn is_git(address: &str) -> bool {
    let known = ["https://", "ssh://", "git@", "file://"];
    known.iter().any(|k| address.starts_with(k))
}

/// Looks at a folder, or clones a Git address beside the plugins, and tells
/// what is in it.
pub fn bring(dir: &Path, address: &str, limit: Duration) -> Result<Incoming, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err("It needs a folder or a Git address".into());
    }
    let (root, clone) = if is_git(address) {
        let waiting = dir.with_file_name("plugins-incoming");
        sweep(&waiting);
        std::fs::create_dir_all(&waiting).map_err(|e| format!("{}: {e}", waiting.display()))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let to = waiting.join(format!("{}-{now}", std::process::id()));
        if let Err(e) = clone_to(address, &to, limit) {
            let _ = std::fs::remove_dir_all(&to);
            return Err(e);
        }
        (to.clone(), Some(to))
    } else {
        let folder = crate::worktree::expand(address);
        let folder = folder
            .canonicalize()
            .map_err(|_| format!("There is no folder {address}, and it's no Git address"))?;
        (folder, None)
    };
    // From here on the clone goes away with `Incoming` or an error.
    let gone = |e: String| {
        if let Some(d) = &clone {
            let _ = std::fs::remove_dir_all(d);
        }
        e
    };
    let file = plugins::manifest_in(&root);
    let text = std::fs::read_to_string(&file)
        .map_err(|_| gone(format!("It has no {} at its top", plugins::MANIFEST)))?;
    let m = plugins::parse(&text)
        .map_err(|e| gone(format!("{}: {}", plugins::MANIFEST, e.replace('\n', " "))))?;
    let mut plugin = described(&root, &m, false);
    plugin.folder = m.id.clone();
    Ok(Incoming {
        plugin,
        from: address.into(),
        clone,
    })
}

/// Clones a crash left behind.
fn sweep(waiting: &Path) {
    let day = Duration::from_secs(24 * 3600);
    for e in std::fs::read_dir(waiting).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok();
        if age.is_some_and(|t| t.elapsed().is_ok_and(|a| a > day)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn clone_to(address: &str, to: &Path, limit: Duration) -> Result<(), String> {
    use crate::agenttask::{OUTPUT_GRACE, collect, kill_group, wait_unreaped};
    let mut cmd = Command::new("git");
    // Nothing of the repository runs: no hooks, no submodules; and nothing
    // asks for a password where nobody sees it.
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "clone",
        "--quiet",
        "--depth",
        "1",
    ])
    .args(["--no-recurse-submodules", "--"])
    .arg(address)
    .arg(to)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let mut child = crate::procs::own_session(&mut cmd)
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    let err = collect(child.stderr.take(), Some(16 * 1024));
    let done = wait_unreaped(&child, limit);
    kill_group(&child);
    let _ = child.wait();
    match done? {
        Some(true) => Ok(()),
        Some(false) => {
            let err = String::from_utf8_lossy(&err.finish(OUTPUT_GRACE, None)).into_owned();
            let last = err.lines().rev().find(|l| !l.trim().is_empty());
            // An address may have a password in it.
            let last = last.unwrap_or("git couldn't clone it");
            Err(last.replace(address, &look::mask_url(address)))
        }
        None => Err(format!("git: no answer in {} s", limit.as_secs())),
    }
}

/// Puts it in its place, off.
pub fn add_plugin(dir: &Path, mut new: Incoming) -> Result<String, String> {
    let id = new.plugin.id.clone();
    let to = dir.join(&id);
    let there = plugins::all_in(dir).0;
    if to.is_symlink() || to.exists() || there.iter().any(|p| p.manifest.id == id) {
        return Err(format!("There is a plugin {id} already"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Off before it is there, so that no hook runs in between.
    plugins::turn(dir, &id, false)?;
    let put = match &new.clone {
        Some(clone) => std::fs::rename(clone, &to),
        None => std::os::unix::fs::symlink(&new.plugin.root, &to),
    };
    put.map_err(|e| format!("{}: {e}", to.display()))?;
    new.clone = None;
    Ok(id)
}

/// A new plugin to start from, off as well.
pub fn new_plugin(dir: &Path, id: &str) -> Result<PathBuf, String> {
    let to = dir.join(id);
    if !plugins::valid_id(id, true) || id.starts_with('.') {
        return Err("An id has letters, digits, . - _ and :".into());
    }
    if to.is_symlink() || to.exists() {
        return Err(format!("There is a plugin {id} already"));
    }
    plugins::turn(dir, id, false)?;
    plugins::scaffold(&to, id)?;
    Ok(to)
}

/// Takes a plugin away: a link goes, a folder goes to the Trash.
pub fn remove_plugin(dir: &Path, folder: &str, trash: Trash) -> Result<(), String> {
    let root = dir.join(folder);
    if folder.is_empty() || folder.contains('/') || folder.starts_with('.') {
        return Err(format!("{folder} is no plugin"));
    }
    // Readable first: else its name would stay in the list of the ones off.
    if root.is_symlink() {
        std::fs::remove_file(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    } else {
        trash(&root)?;
    }
    // One of that name added by hand later is on, as any other.
    plugins::turn(dir, folder, true)
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::{bench, clean, write};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(file: &Path, text: &str) {
        write(file, &format!("#!/bin/sh\n{text}"));
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Stand-ins for the agents: they note how they were called.
    fn tools(p: &Places) -> Tools {
        let bin = p.home.join("bin");
        let log = p.home.join("log").display().to_string();
        let say = format!("printf '%s|' \"$PWD\" \"$@\" >> '{log}'; echo >> '{log}'\n");
        let json = p.claude_json.display();
        script(
            &bin.join("claude"),
            &format!(
                "{say}case $2 in add-json) v=$(cat); echo \"$v\" >> '{log}'\n\
                 echo \"{{\\\"mcpServers\\\": {{\\\"$5\\\": $v}}}}\" > '{json}'; echo \"added $v\";;\n\
                 get) printf 'x:\\n  Status: ✗ Failed hush-1\\n  Environment:\\n    K=hush-1\\n';;\n\
                 remove) echo '{{}}' > '{json}';; esac\n"
            ),
        );
        let toml = p.codex.join("config.toml").display().to_string();
        script(
            &bin.join("codex"),
            &format!(
                "{say}case $2 in add) [ \"$3\" = bad ] && {{ echo \"no: $5\" >&2; exit 1; }}\n\
                 [ \"$3\" = lost ] && exit 0\n\
                 mkdir -p \"$(dirname '{toml}')\"; printf '[mcp_servers.%s]\\ncommand = \"c\"\\n' \"$3\" >> '{toml}';;\n\
                 get) echo '{{\"enabled\": false}}';; esac\n"
            ),
        );
        Tools {
            path: Some(format!("{}:/usr/bin:/bin", bin.display())),
            limit: Duration::from_secs(20),
            env: Vec::new(),
        }
    }

    fn log(p: &Places) -> String {
        let text = std::fs::read_to_string(p.home.join("log")).unwrap_or_default();
        text.replace(&p.main.as_ref().unwrap().display().to_string(), "APP")
    }

    #[test]
    fn adds_through_the_agents_own_commands() {
        let p = bench("add");
        let t = tools(&p);
        let d = typed("npx -y 'a b'", "K=hush-1\n\nL = x=y").unwrap();
        add(&p, &t, Agent::Claude, Scope::User, "one", &d).unwrap();
        // The values aren't among the arguments.
        let l = log(&p);
        let (args, json) = l.split_once('\n').unwrap();
        assert_eq!(args, "APP|mcp|add-json|-s|user|one|-|");
        let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
        let want = serde_json::json!({"type": "stdio", "command": "npx", "args": ["-y", "a b"],
            "env": {"K": "hush-1", "L": "x=y"}});
        assert_eq!(v, want);
        let again = add(&p, &t, Agent::Claude, Scope::User, "one", &d).unwrap_err();
        assert!(again.contains("already"));

        std::fs::remove_file(p.home.join("log")).unwrap();
        add(&p, &t, Agent::Codex, Scope::User, "one", &d).unwrap();
        assert_eq!(
            log(&p),
            "APP|mcp|add|one|--env|K=hush-1|--env|L=x=y|--|npx|-y|a b|\n"
        );
        // It said no, and repeated a value.
        let e = add(&p, &t, Agent::Codex, Scope::User, "bad", &d).unwrap_err();
        assert_eq!(e, "codex: no: K=…");
        let e = add(&p, &t, Agent::Codex, Scope::User, "lost", &d).unwrap_err();
        assert_eq!(e, "codex didn't write it down");
        let e = add(&p, &t, Agent::OpenCode, Scope::User, "one", &d).unwrap_err();
        assert_eq!(e, "opencode isn't installed");
        clean(&p);
    }

    #[test]
    fn a_broken_file_is_never_given_to_the_agent() {
        let p = bench("nobroken");
        let t = tools(&p);
        write(&p.claude_json, "{\"mcpServers\": {");
        let d = typed("x", "").unwrap();
        for e in [
            add(&p, &t, Agent::Claude, Scope::User, "a", &d),
            remove(&p, &t, Agent::Claude, Scope::User, "a"),
        ] {
            assert!(e.unwrap_err().contains("not valid JSON"));
        }
        assert_eq!(
            std::fs::read_to_string(&p.claude_json).unwrap(),
            "{\"mcpServers\": {"
        );
        assert_eq!(log(&p), "");
        clean(&p);
    }

    #[test]
    fn removes_and_checks() {
        let p = bench("remove");
        let t = tools(&p);
        let d = typed("x", "K=hush-1").unwrap();
        add(&p, &t, Agent::Claude, Scope::User, "one", &d).unwrap();
        let said = check(&p, &t, Agent::Claude, Scope::User, "one").unwrap();
        assert_eq!(said, "Claude Code: ✗ Failed …");
        remove(&p, &t, Agent::Claude, Scope::User, "one").unwrap();
        assert!(log(&p).ends_with("APP|mcp|remove|-s|user|--|one|\n"));
        assert!(remove(&p, &t, Agent::Claude, Scope::User, "one").is_err());
        add(&p, &t, Agent::Codex, Scope::User, "one", &d).unwrap();
        let said = check(&p, &t, Agent::Codex, Scope::User, "one").unwrap();
        assert_eq!(said, "Codex reads it, turned off");
        // It said yes and did nothing.
        let e = remove(&p, &t, Agent::Codex, Scope::User, "one").unwrap_err();
        assert_eq!(e, "codex left it there");
        assert!(removable(Agent::OpenCode, Scope::User).is_err());
        clean(&p);
    }

    #[test]
    fn what_an_agent_cannot_have_is_said_before() {
        let web = typed("https://h.io/m", "X-Key: hush").unwrap().show();
        assert!(
            refusal(Agent::Codex, Scope::User, &web)
                .unwrap()
                .contains("X-Key")
        );
        assert_eq!(refusal(Agent::OpenCode, Scope::User, &web), None);
        assert!(refusal(Agent::OpenCode, Scope::Local, &web).is_some());
        assert!(refusal(Agent::Codex, Scope::Project, &web).is_some());
        let mut d = typed("x", "K=${HOME}").unwrap().show();
        let copy = |d: &Shown| copy_refusal(Agent::Claude, Agent::Codex, Scope::User, d);
        assert!(copy(&d).unwrap().contains("fills in"));
        (d.filled_in, d.rest) = (false, vec!["timeout".into()]);
        assert_eq!(copy(&d), None);
        d.rest.push("cwd".into());
        assert_eq!(copy(&d).unwrap(), "a copy would lose cwd");
    }

    #[test]
    fn what_is_typed_becomes_a_server() {
        let w = |t: &str| words(t).unwrap();
        assert_eq!(w(r#"a "b \" c" d\ e '' "#), ["a", "b \" c", "d e", ""]);
        assert!(words("a 'b").is_err());
        let d = typed(" https://h.io/m ", "Authorization: Bearer hush-token").unwrap();
        assert_eq!(
            d.headers[0],
            ("Authorization".into(), "Bearer hush-token".into())
        );
        assert!(d.secrets().contains(&"hush-token".to_string()));
        for (a, v) in [
            ("", ""),
            ("A=b x", ""),
            ("x", "hush"),
            ("x", "=hush"),
            ("x", "a b=hush"),
            ("https://a b", ""),
        ] {
            let Err(e) = typed(a, v) else {
                panic!("{a} {v}")
            };
            assert!(!e.contains("hush"), "{e}");
        }
        assert_eq!(name_problem("a-b_1"), None);
        for bad in ["", "-a", "a b", "a.b"] {
            assert!(name_problem(bad).is_some());
        }
    }

    #[test]
    fn copies_a_skill_whole_and_trashes_only_skills() {
        let p = bench("skillcopy");
        let from = p.claude.join("skills/draw");
        write(
            &from.join("SKILL.md"),
            "---\nname: draw\ndescription: d\n---\n",
        );
        script(&from.join("scripts/run.sh"), "true\n");
        write(&from.join(".git/HEAD"), "x");
        write(&p.claude.join("shared.md"), "shared");
        std::os::unix::fs::symlink("SKILL.md", from.join("in")).unwrap();
        std::os::unix::fs::symlink("../../shared.md", from.join("out")).unwrap();
        let to = look::skill_folder(&p, Agent::Codex, false)
            .unwrap()
            .join("draw");
        copy_skill(&from, &to).unwrap();
        assert!(!to.join(".git").exists());
        assert_eq!(std::fs::read_to_string(to.join("out")).unwrap(), "shared");
        assert_eq!(
            std::fs::read_link(to.join("in")).unwrap(),
            Path::new("SKILL.md")
        );
        let mode = std::fs::metadata(to.join("scripts/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
        assert!(
            copy_skill(&from, &to)
                .unwrap_err()
                .contains("exists already")
        );
        let left = std::fs::read_dir(to.parent().unwrap()).unwrap().count();
        assert_eq!(left, 1);

        fn away(d: &Path) -> Result<(), String> {
            std::fs::remove_dir_all(d).map_err(|e| e.to_string())
        }
        trash_skill(&p, &to, away).unwrap();
        assert!(!to.exists() && from.exists());
        assert!(trash_skill(&p, &p.home.join("bin"), away).is_err());
        clean(&p);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(ok.success(), "{args:?}");
    }

    #[test]
    fn an_added_plugin_is_off_until_somebody_turns_it_on() {
        let p = bench("plugins");
        let src = p.home.join("src/demo");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        plugins::scaffold(&src, "me.demo").unwrap();
        let limit = Duration::from_secs(30);
        // A folder.
        let new = bring(&p.plugins, src.to_str().unwrap(), limit).unwrap();
        let said: Vec<String> = new
            .plugin
            .adds
            .iter()
            .map(|a| format!("{} {}: {}", a.what, a.title, a.command))
            .collect();
        assert_eq!(
            said,
            [
                "action demo: say hello: ./hello.sh",
                "hook agent.done: ./on-done.sh"
            ]
        );
        assert!(!p.plugins.exists(), "only looked at");
        add_plugin(&p.plugins, new).unwrap();
        let on = || {
            plugins::all_in(&p.plugins)
                .0
                .iter()
                .filter(|p| p.on)
                .count()
        };
        assert_eq!(on(), 0);
        let (all, _) = installed(&p.plugins);
        assert!(!all[0].on && all[0].link.is_some() && all[0].problems.is_empty());
        let again = bring(&p.plugins, src.to_str().unwrap(), limit).unwrap();
        assert!(
            add_plugin(&p.plugins, again)
                .unwrap_err()
                .contains("already")
        );
        plugins::turn(&p.plugins, "me.demo", true).unwrap();
        assert_eq!(on(), 1);
        fn never(_: &Path) -> Result<(), String> {
            panic!("a link doesn't go to the Trash")
        }
        remove_plugin(&p.plugins, "me.demo", never).unwrap();
        assert!(src.join("hello.sh").exists());

        // A Git address; not taken, nothing of it stays.
        git(&src, &["init", "-q"]);
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "a"]);
        let address = format!("file://{}", src.display());
        let waiting = p.plugins.with_file_name("plugins-incoming");
        let count = || std::fs::read_dir(&waiting).unwrap().count();
        let new = bring(&p.plugins, &address, limit).unwrap();
        assert_eq!(count(), 1);
        drop(new);
        assert_eq!(count(), 0);
        let new = bring(&p.plugins, &address, limit).unwrap();
        add_plugin(&p.plugins, new).unwrap();
        assert_eq!((count(), on()), (0, 0));
        assert!(p.plugins.join("me.demo/hello.sh").exists());
        for bad in ["", "/nowhere", "ext::sh -c x", "file:///nowhere/x"] {
            assert!(bring(&p.plugins, bad, limit).is_err(), "{bad}");
        }
        assert_eq!(count(), 0);
        // Made here: off too.
        new_plugin(&p.plugins, "mine").unwrap();
        assert_eq!((installed(&p.plugins).0.len(), on()), (2, 0));
        assert!(new_plugin(&p.plugins, "mine").is_err());
        assert!(new_plugin(&p.plugins, "../x").is_err());
        assert!(new_plugin(&p.plugins, "..").is_err());
        // A broken one is listed with what is wrong.
        write(&p.plugins.join("bad/ring-plugin.toml"), "id = 1");
        let (all, _) = installed(&p.plugins);
        let bad = all.iter().find(|p| p.folder == "bad").unwrap();
        assert!(!bad.on && !bad.problems.is_empty());
        clean(&p);
    }
}
