//! `agents.toml`: how the person's agents are started. A table named like
//! an agent (`[claude]`) says how that one always starts; any other name
//! (`[claude-work]`) is one more agent in the menus, for example the same
//! one with another account. Read each time it is needed, so an edit
//! counts for the next agent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::agents;

/// What the file says when it is opened for the first time.
pub const STARTER: &str = r##"# Agents: how yours are started. Every table is one agent of the + menu.
#
# Named like an agent (claude, codex, opencode, agy...): how it always starts.
#
# [claude]
# model = "opus"
#
# Any other name is one more agent, here Claude Code with another account
# (it asks you to sign in the first time):
#
# [claude-work]
# agent = "claude"
# name = "Claude (work)"
# env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }
#
# What a table can have:
#   agent    which agent it is
#   name     what menus call it
#   command  its program, when it isn't the usual one: "~/bin/claude-next"
#   args     more arguments: ["--add-dir", "../docs"]
#   env      environment variables; ~ is your home folder
#   model, effort, mode
#            what a new chat starts with, named as the agent names them. In
#            its own terminal: Claude Code, Codex and Antigravity.
#   default  true: the first one in the menus
"##;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    /// The table's name: what `ring chat`, `start_agent:` and so on take.
    #[serde(skip)]
    pub id: String,
    pub agent: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub default: bool,
}

fn known(id: &str) -> bool {
    agents::KNOWN.iter().any(|(_, c)| *c == id)
}

impl Profile {
    /// An agent nobody wrote a table for.
    pub fn plain(agent: &str) -> Profile {
        Profile {
            id: agent.to_string(),
            agent: agent.to_string(),
            name: agents::display_name(agent),
            ..Profile::default()
        }
    }

    fn checked(mut self, id: &str) -> Result<Profile, String> {
        let plain = |c: char| c.is_alphanumeric() || "-_.".contains(c);
        if id.starts_with('-') || !id.chars().all(plain) {
            return Err("a name has letters, digits, - _ and . only".into());
        }
        self.id = id.to_string();
        if self.agent.is_empty() && known(id) {
            self.agent = id.to_string();
        }
        if known(id) && self.agent != id {
            return Err(format!("{id} is an agent itself: pick another name"));
        }
        if self.agent.is_empty() {
            return Err("which agent is it? agent = \"claude\"".into());
        }
        if !agents::is_agent(&self.agent) {
            return Err(format!("no agent {:?} is known", self.agent));
        }
        if self.name.trim().is_empty() {
            self.name = match known(id) {
                true => agents::display_name(id),
                false => id.to_string(),
            };
        }
        Ok(self)
    }

    /// Its environment, `~` written out.
    pub fn env(&self) -> impl Iterator<Item = (&str, String)> {
        self.env.iter().map(|(k, v)| (k.as_str(), at_home(v)))
    }

    /// What a new chat starts with.
    pub fn settings(&self) -> Vec<(String, String)> {
        [
            ("model", &self.model),
            ("effort", &self.effort),
            ("mode", &self.mode),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
    }

    /// `argv` of its agent, with its own program and arguments. They come
    /// first: what is said later wins.
    pub fn argv(&self, mut argv: Vec<String>) -> Vec<String> {
        if !self.command.is_empty() {
            argv[0] = at_home(&self.command);
        }
        argv.splice(1..1, self.args.iter().cloned());
        argv
    }

    /// The program for a terminal, with `rest` after it.
    pub fn terminal(&self, rest: &[String]) -> Vec<String> {
        let mut argv = vec![self.agent.clone()];
        for (id, value) in self.settings() {
            argv.extend(flags(&self.agent, &id, &value));
        }
        argv.extend(rest.iter().cloned());
        self.argv(argv)
    }
}

/// How `agent`'s terminal interface takes a setting (none: not at all).
fn flags(agent: &str, id: &str, value: &str) -> Vec<String> {
    let v = value.to_string();
    match (agent, id) {
        ("claude" | "agy", "model" | "effort") => vec![format!("--{id}"), v],
        ("claude", "mode") => vec!["--permission-mode".into(), v],
        ("agy", "mode") => vec!["--mode".into(), v],
        ("codex", "model") => vec!["--model".into(), v],
        ("codex", "effort") => vec!["-c".into(), format!("model_reasoning_effort={v}")],
        ("codex", "mode") => {
            let (sandbox, asks) = match value {
                "read" => ("read-only", "on-request"),
                "auto" => ("workspace-write", "on-request"),
                "full" => ("danger-full-access", "never"),
                _ => return Vec::new(),
            };
            ["--sandbox", sandbox, "--ask-for-approval", asks]
                .map(String::from)
                .to_vec()
        }
        _ => Vec::new(),
    }
}

/// `~/…` written out.
fn at_home(text: &str) -> String {
    let path = crate::worktree::expand(text);
    path.to_string_lossy().into_owned()
}

/// The profiles of a file and what is wrong in it. A broken one doesn't
/// take the others with it.
pub fn parse(text: &str) -> (Vec<Profile>, Vec<String>) {
    let table = match toml::from_str::<toml::Table>(text) {
        Ok(t) => t,
        Err(e) => return (Vec::new(), vec![e.message().to_string()]),
    };
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (id, value) in table {
        let read = value.try_into::<Profile>();
        match read
            .map_err(|e| e.message().to_string())
            .and_then(|p| p.checked(&id))
        {
            Ok(p) => good.push(p),
            Err(e) => bad.push(format!("[{id}] {e}")),
        }
    }
    (good, bad)
}

pub fn path() -> PathBuf {
    crate::config::config_dir().join("agents.toml")
}

pub fn load_from(path: &Path) -> (Vec<Profile>, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => (Vec::new(), vec![e.to_string()]),
    }
}

pub fn load() -> (Vec<Profile>, Vec<String>) {
    load_from(&path())
}

/// What `id` starts: its table, else the plain agent of that name. An
/// error names what is wrong with its table, which must not be passed over:
/// the agent would start with another account or other permissions.
pub fn pick(file: (Vec<Profile>, Vec<String>), id: &str) -> Result<Profile, String> {
    let (all, bad) = file;
    if let Some(p) = all.into_iter().find(|p| p.id == id) {
        return Ok(p);
    }
    let own = format!("[{id}]");
    let wrong = |b: &&String| b.starts_with(&own) || (!b.starts_with('[') && !known(id));
    match bad.iter().find(wrong) {
        Some(b) => Err(format!("agents.toml: {b}")),
        None => Ok(Profile::plain(id)),
    }
}

pub fn resolve(id: &str) -> Result<Profile, String> {
    pick(load(), id)
}

/// The name of a profile or an agent for people.
pub fn name_of(profiles: &[Profile], id: &str) -> String {
    let p = profiles.iter().find(|p| p.id == id);
    p.map_or_else(|| agents::display_name(id), |p| p.name.clone())
}

/// The agent behind `id`: a profile's, or `id` itself.
pub fn agent_of(profiles: &[Profile], id: &str) -> String {
    let p = profiles.iter().find(|p| p.id == id);
    p.map_or(id, |p| &p.agent).to_string()
}

/// An agent as the menus list it.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub there: bool,
}

/// Who could go on for the agent `id` at its usage limit: the other entries
/// of the same agent first, and whether each uses the same environment, so
/// most likely the same account.
pub fn instead_of(id: &str, all: &[Profile], there: Vec<Listed>) -> Vec<(Listed, bool)> {
    let agent = agent_of(all, id);
    let env = |id: &str| all.iter().find(|p| p.id == id).map(|p| p.env.clone());
    let own = env(id).unwrap_or_default();
    let mut found: Vec<(Listed, bool)> = there
        .into_iter()
        .filter(|l| l.id != id)
        .map(|l| {
            let same = l.agent == agent && env(&l.id).unwrap_or_default() == own;
            (l, same)
        })
        .collect();
    found.sort_by_key(|(l, same)| (l.agent != agent, *same));
    found
}

fn own_entry(p: &Profile) -> Listed {
    Listed {
        id: p.id.clone(),
        name: p.name.clone(),
        agent: p.agent.clone(),
        there: true,
    }
}

/// Every agent of the menus: the known ones, each with its profiles after
/// it, the default one first. `found`: the installed ones, None while
/// nobody knows yet (the usual ones count as there).
pub fn listed(profiles: &[Profile], found: Option<&[String]>) -> Vec<Listed> {
    let mut all = Vec::new();
    for (i, (name, cmd)) in agents::KNOWN.iter().enumerate() {
        let usual = i < agents::ALWAYS_LISTED;
        let there = found.map_or(usual, |f| f.iter().any(|c| c == cmd));
        let own = profiles.iter().find(|p| p.id == *cmd);
        let itself = Listed {
            id: cmd.to_string(),
            name: own.map_or(name.to_string(), |p| p.name.clone()),
            agent: cmd.to_string(),
            there: there || own.is_some_and(|p| !p.command.is_empty()),
        };
        if itself.there || usual {
            all.push(itself);
        }
        let more = profiles.iter().filter(|p| p.agent == *cmd && p.id != *cmd);
        all.extend(
            more.filter(|p| there || !p.command.is_empty())
                .map(own_entry),
        );
    }
    // Agents nobody looks for: whoever wrote a table for one has it.
    all.extend(profiles.iter().filter(|p| !known(&p.agent)).map(own_entry));
    let first = profiles.iter().find(|p| p.default);
    if let Some(at) = first.and_then(|p| all.iter().position(|l| l.id == p.id && l.there)) {
        all[..=at].rotate_right(1);
    }
    all
}

/// The profile a terminal's command names (`ring agent exec work ...`).
pub fn in_command(command: &str) -> Option<&str> {
    command
        .strip_prefix(EXEC)
        .and_then(|rest| rest.split_whitespace().next())
}

/// What is typed into a shell to start a profile.
pub const EXEC: &str = "ring agent exec ";

/// The same as words for a terminal without the shell's PATH.
pub fn exec_words(id: &str) -> Vec<String> {
    let ring = std::env::current_exe().unwrap_or_else(|_| "ring".into());
    let ring = ring.to_string_lossy().into_owned();
    vec![ring, "agent".into(), "exec".into(), id.into()]
}

/// The shell line for `line` ("claude --resume x"), where its first word
/// is a profile: that has its own program and environment.
pub fn shell_line(profiles: &[Profile], line: &str) -> String {
    let id = line.split_whitespace().next().unwrap_or("");
    match profiles.iter().any(|p| p.id == id) {
        true => format!("{EXEC}{line}"),
        false => line.to_string(),
    }
}

/// `ring agent exec <profile> [arguments]`: this process becomes the
/// agent. Returns only when that failed.
pub fn exec(id: &str, rest: &[String]) -> String {
    use std::os::unix::process::CommandExt;
    let p = match resolve(id) {
        Ok(p) if agents::is_agent(&p.agent) => p,
        Ok(_) => return format!("no [{id}] in {}", path().display()),
        Err(e) => return e,
    };
    let argv = p.terminal(rest);
    let e = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .envs(p.env())
        .exec();
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("{} is not installed (not in PATH)", argv[0]),
        _ => format!("{}: {e}", argv[0]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
        [claude]
        model = "opus"
        args = ["--add-dir", "../docs"]

        [claude-work]
        agent = "claude"
        name = "Claude (work)"
        env = { CLAUDE_CONFIG_DIR = "~/.claude-work", TEAM = "a~b" }

        [night]
        agent = "codex"
        command = "/opt/codex"
        effort = "high"
        mode = "full"
        default = true
    "#;

    fn words(list: &[String]) -> String {
        list.join(" ")
    }

    #[test]
    fn another_account_of_the_same_agent_goes_on_first() {
        let extra = "[claude-fast]\nagent = \"claude\"\nname = \"Fast\"\n";
        let (all, _) = parse(&format!("{FILE}\n{extra}"));
        let there = |id: &str, agent: &str| Listed {
            id: id.into(),
            name: id.into(),
            agent: agent.into(),
            there: true,
        };
        let there = vec![
            there("codex", "codex"),
            there("claude", "claude"),
            there("claude-fast", "claude"),
            there("claude-work", "claude"),
        ];
        let of = |id: &str, there: &[Listed]| -> Vec<(String, bool)> {
            let found = instead_of(id, &all, there.to_vec());
            found.into_iter().map(|(l, same)| (l.id, same)).collect()
        };
        let is = |id: &str, same| (id.to_string(), same);
        let from_plain = [
            is("claude-work", false),
            is("claude-fast", true),
            is("codex", false),
        ];
        assert_eq!(of("claude", &there), from_plain);
        let from_work = [
            is("claude", false),
            is("claude-fast", false),
            is("codex", false),
        ];
        assert_eq!(of("claude-work", &there), from_work);
        assert!(of("claude", &there[1..2]).is_empty(), "nobody else");
    }

    #[test]
    fn a_profile_changes_how_its_agent_starts() {
        let (all, bad) = parse(FILE);
        assert!(bad.is_empty(), "{bad:?}");
        let get = |id: &str| all.iter().find(|p| p.id == id).unwrap();
        let claude = get("claude");
        assert_eq!(
            (claude.agent.as_str(), claude.name.as_str()),
            ("claude", "Claude Code")
        );
        let chat = claude.argv(vec!["claude".into(), "-p".into()]);
        assert_eq!(words(&chat), "claude --add-dir ../docs -p");
        assert_eq!(claude.settings(), [("model".into(), "opus".into())]);
        let own = claude.terminal(&["--resume".into(), "x".into()]);
        assert_eq!(
            words(&own),
            "claude --add-dir ../docs --model opus --resume x"
        );
        assert_eq!(
            words(&get("night").terminal(&[])),
            "/opt/codex -c model_reasoning_effort=high \
             --sandbox danger-full-access --ask-for-approval never"
        );
        let env: Vec<(&str, String)> = get("claude-work").env().collect();
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            env[0],
            ("CLAUDE_CONFIG_DIR", format!("{home}/.claude-work"))
        );
        assert_eq!(env[1], ("TEAM", "a~b".into()));
    }

    #[test]
    fn a_broken_profile_leaves_the_others() {
        let (all, bad) = parse(
            "[claude]\nmodle = 'x'\n[codex]\nmodel = 'y'\n[work]\nname = 'W'\n\
             [mine]\nagent = 'nobody'\n[opencode]\nagent = 'claude'\n['a b']\nagent = 'pi'",
        );
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "codex");
        let text = bad.join("\n");
        for part in [
            "[claude] unknown field `modle`",
            "[work] which agent",
            "[mine] no agent \"nobody\"",
            "[opencode] opencode is an agent itself",
            "[a b] a name has",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        // The person hears of it, unless a plain agent is what they get.
        let file = |text: &str| parse(text);
        assert!(pick(file("[claude]\nmodle = 'x'"), "claude").is_err());
        assert!(pick(file("[work]\nname = 'W'"), "claude").is_ok());
        assert!(pick(file("[work"), "work").is_err());
        assert_eq!(pick(file("[work"), "codex"), Ok(Profile::plain("codex")));
        assert_eq!(parse("[claude").1.len(), 1);
        assert_eq!(parse(STARTER), (Vec::new(), Vec::new()));
        let missing = std::env::temp_dir().join("ring-no-such-agents.toml");
        assert_eq!(load_from(&missing), (Vec::new(), Vec::new()));
    }

    #[test]
    fn the_starter_file_explains_what_works() {
        let example: String = STARTER
            .lines()
            .filter_map(|l| l.strip_prefix("# "))
            .filter(|l| l.starts_with('[') || l.contains(" = "))
            .map(|l| format!("{l}\n"))
            .collect();
        let (all, bad) = parse(&example);
        assert!(bad.is_empty(), "{bad:?} in\n{example}");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn menus_list_profiles_after_their_agent_and_the_default_first() {
        let (all, _) = parse(FILE);
        let ids = |found: Option<&[String]>| -> Vec<String> {
            let there = listed(&all, found).into_iter().filter(|l| l.there);
            there.map(|l| l.id).collect()
        };
        let only_claude = ["claude".to_string()];
        // Codex isn't installed, but [night] brings its own program.
        assert_eq!(ids(Some(&only_claude)), ["night", "claude", "claude-work"]);
        assert_eq!(ids(Some(&[])), ["night"]);
        assert_eq!(ids(None)[..3], ["night", "claude", "claude-work"]);
        let (droid, _) = parse("[droid]\nagent = 'droid'");
        assert_eq!(listed(&droid, Some(&[])).last().unwrap().id, "droid");
        let plain = listed(&[], Some(&only_claude));
        assert_eq!(plain.len(), agents::ALWAYS_LISTED);
        assert_eq!(plain.iter().filter(|l| l.there).count(), 1);
        assert_eq!(agent_of(&all, "night"), "codex");
        assert_eq!(agent_of(&all, "goose"), "goose");
        assert_eq!(name_of(&all, "claude-work"), "Claude (work)");
        assert_eq!(name_of(&all, "goose"), "Goose");
    }

    #[test]
    fn a_shell_gets_the_profile_by_name() {
        let (all, _) = parse(FILE);
        let line = shell_line(&all, "claude-work --resume x");
        assert_eq!(line, "ring agent exec claude-work --resume x");
        assert_eq!(in_command(&line), Some("claude-work"));
        assert_eq!(shell_line(&all, "codex"), "codex");
        assert_eq!(in_command("codex"), None);
    }
}
