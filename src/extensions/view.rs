//! The screen of `ring extensions` without any I/O: keys and clicks in,
//! rows and commands out. It never has the values of variables, but for
//! those being typed into the form.

use super::change::{self, Adds, Plugin};
use super::look::{Agent, Problem, Scope, Server, Skill, State};
use crate::chat::field::Field;
use crate::editor::keys::{K, Key, MouseKind, m};
use crate::tui::{
    ACCENT, Button, Colors, DIM, Entry, HelpLine, Ink, Presses, Spot, Title, byte_at, caret_at,
    cells, edit_key, head, is_yes, latin, light, mix, overlay, press, prose, put_buttons, put_help,
    put_message, put_row, vertical,
};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Mcp,
    Skills,
    Plugins,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Mcp, Tab::Skills, Tab::Plugins];

    pub fn id(self) -> &'static str {
        match self {
            Tab::Mcp => "mcp",
            Tab::Skills => "skills",
            Tab::Plugins => "plugins",
        }
    }

    pub fn parse(s: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|t| t.id() == s)
    }

    fn title(self) -> &'static str {
        match self {
            Tab::Mcp => "MCP Servers",
            Tab::Skills => "Skills",
            Tab::Plugins => "Plugins",
        }
    }
}

/// Everything there is, as it was looked up at once.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub servers: Vec<Server>,
    pub skills: Vec<Skill>,
    pub plugins: Vec<Plugin>,
    /// What can't be read, for each tab.
    pub bad: [Vec<Problem>; 3],
    /// Where a server can go: the file it would be in.
    pub files: Vec<(Agent, Scope, PathBuf)>,
    /// Where a copy of a skill can go; true: the project's.
    pub folders: Vec<(Agent, bool, PathBuf)>,
    /// The file that says which plugins are off.
    pub off_file: PathBuf,
}

/// A server from the form.
#[derive(Clone, PartialEq)]
pub struct Draft {
    pub name: String,
    pub address: String,
    pub values: String,
    pub agents: Vec<Agent>,
    pub scope: Scope,
}

impl std::fmt::Debug for Draft {
    // Without what was typed as address and values: they have secrets.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let of = (&self.name, &self.agents, self.scope);
        f.debug_tuple("Draft").field(&of).finish()
    }
}

/// A server of an agent: name, agent, scope.
pub type Which = (String, Agent, Scope);

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Quit,
    Refresh,
    Copy(String),
    /// In the editor, at a line.
    Open(PathBuf, u32),
    /// In the file manager.
    Folder(PathBuf),
    Check(Which),
    Add(Draft),
    CopyServer(Which, Agent, Scope),
    RemoveServer(Which),
    CopySkill(PathBuf, PathBuf),
    TrashSkill(PathBuf),
    Turn(String, bool),
    RemovePlugin(String),
    NewPlugin(String),
    /// Looks at a plugin in a folder or a Git address.
    Bring(String),
    /// Yes or no to the one that was looked at.
    Take(bool),
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Server(String),
    /// The server of one agent.
    Entry(Which),
    Skill(PathBuf),
    /// One of the folders a skill is in.
    Place(PathBuf, PathBuf),
    Plugin(String),
}

impl Item {
    /// The one it unfolds from.
    fn top(&self) -> Item {
        match self {
            Item::Entry((name, ..)) => Item::Server(name.clone()),
            Item::Place(key, _) => Item::Skill(key.clone()),
            i => i.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// A server's name, or the only field of a small form.
    Name,
    Address,
    Values,
    Agent(Agent),
    Scope,
    Save,
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Key(char),
    Tab(Tab),
    Item(usize),
    /// A line of an open list or question.
    Choice(usize),
    /// A part of a form; for text its row and where it starts.
    Part(Part, usize, usize),
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Server,
    /// A folder or Git address of a plugin.
    Bring,
    /// The id of a new plugin.
    New,
}

struct Form {
    what: What,
    name: Field,
    address: Field,
    values: Field,
    agents: Vec<Agent>,
    scope: Scope,
    at: Part,
}

impl Form {
    fn text(&mut self, p: Part) -> Option<&mut Field> {
        match p {
            Part::Name => Some(&mut self.name),
            Part::Address => Some(&mut self.address),
            Part::Values => Some(&mut self.values),
            _ => None,
        }
    }

    fn touched(&self) -> bool {
        [&self.name, &self.address, &self.values]
            .iter()
            .any(|f| !f.is_empty())
    }

    fn web(&self) -> bool {
        self.address.text().trim_start().starts_with("http")
    }
}

/// A question: what it says, what yes is called, what yes does.
struct Ask {
    title: String,
    lines: Vec<String>,
    yes: &'static str,
    cmd: Option<Cmd>,
}

struct Pick {
    title: String,
    /// The line, its detail, and what it asks then; Err: why it can't be.
    list: Vec<(String, Result<Ask, String>)>,
    sel: usize,
}

enum Mode {
    Browse,
    Help(usize),
    Ask(Ask),
    Pick(Pick),
    /// What went wrong, until it was read.
    Note(String),
}

pub struct View {
    pub cmds: Vec<Cmd>,
    pub colors: Colors,
    home: PathBuf,
    /// The project's name; None: there is none here.
    project: Option<String>,
    data: Option<Data>,
    /// The ones on this computer; None: not known yet.
    agents: Option<Vec<Agent>>,
    /// What is being done right now.
    pub busy: Option<String>,
    tab: Tab,
    open: Option<Item>,
    cursor: Option<Item>,
    index: usize,
    /// Just added: it is shown once it is in the list.
    goal: Option<Item>,
    filter: Field,
    filtering: bool,
    form: Option<Form>,
    incoming: Option<(Plugin, String)>,
    mode: Mode,
    message: Option<(String, Instant)>,
    top: usize,
    total: usize,
    follow: bool,
    size: (usize, usize),
    hits: Vec<Spot<Hit>>,
    mouse: Option<(usize, usize)>,
    presses: Presses,
}

const NOTE_FOR: Duration = Duration::from_secs(8);

const KEYS: &[HelpLine] = &[
    ("1 2 3  Tab", "MCP servers, skills, plugins", '\0'),
    ("↑ ↓  j k", "up, down", '\0'),
    ("↩", "unfold it", '\n'),
    ("n", "add a server; make a plugin", 'n'),
    ("a", "add a plugin from a folder or Git address", 'a'),
    ("Space", "a plugin on or off", ' '),
    ("c", "ask the agent about a server", 'c'),
    ("p", "copy it to another agent", 'p'),
    ("o", "open its file or folder", 'o'),
    ("e", "a plugin's ring-plugin.toml in the editor", 'e'),
    ("d", "remove it", 'd'),
    ("/", "filter by name", '/'),
    ("r", "look again", 'r'),
    ("q", "close", 'q'),
];

fn q(name: &str) -> String {
    format!("\u{201c}{name}\u{201d}")
}

fn names(agents: &[Agent]) -> String {
    let all: Vec<String> = agents.iter().map(|a| a.name()).collect();
    all.join(" · ")
}

/// a, b and c
fn listed(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl View {
    pub fn new(home: PathBuf, project: Option<&Path>, tab: Tab) -> View {
        let name = |p: &Path| Some(p.file_name()?.to_string_lossy().into_owned());
        View {
            cmds: Vec::new(),
            colors: Colors::default(),
            home,
            project: project.and_then(name),
            data: None,
            agents: None,
            busy: None,
            tab,
            open: None,
            cursor: None,
            index: 0,
            goal: None,
            filter: Field::default(),
            filtering: false,
            form: None,
            incoming: None,
            mode: Mode::Browse,
            message: None,
            top: 0,
            total: 0,
            follow: true,
            size: (80, 24),
            hits: Vec::new(),
            mouse: None,
            presses: Presses::default(),
        }
    }

    pub fn set(&mut self, data: Data) {
        self.data = Some(data);
        if let Some(g) = self.goal.clone()
            && self.groups().contains(&g)
        {
            self.goal = None;
            self.unfold(g);
        }
    }

    pub fn set_agents(&mut self, agents: Vec<Agent>) {
        if let Some(f) = &mut self.form {
            f.agents.retain(|a| agents.contains(a));
        }
        self.agents = Some(agents);
    }

    pub fn show(&mut self, tab: Tab) {
        if tab != self.tab {
            (self.tab, self.open, self.cursor) = (tab, None, None);
            (self.index, self.top) = (0, 0);
            self.filter.set("");
            self.filtering = false;
        }
    }

    /// What came of something. An error stays until it was read.
    pub fn say(&mut self, r: Result<String, String>) {
        match r {
            Ok(t) if t.is_empty() => {}
            Ok(t) => self.message = Some((t, Instant::now())),
            Err(e) => self.mode = Mode::Note(e),
        }
    }

    /// How adding a server went for each agent. The form stays for those it
    /// didn't work for.
    pub fn added(&mut self, name: &str, all: Vec<(Agent, Result<(), String>)>) {
        let ok = all.iter().filter(|r| r.1.is_ok()).map(|r| r.0);
        let ok: Vec<Agent> = ok.collect();
        let bad: Vec<String> = all.iter().filter_map(|r| r.1.clone().err()).collect();
        if !ok.is_empty() {
            self.show(Tab::Mcp);
            self.goal = Some(Item::Server(name.into()));
        }
        let done = match ok.is_empty() {
            true => String::new(),
            false => format!("Added for {}. New sessions have it", names(&ok)),
        };
        if bad.is_empty() {
            self.form = None;
            return self.say(Ok(done));
        }
        if let Some(f) = &mut self.form {
            f.agents.retain(|a| !ok.contains(a));
        }
        let text = [vec![done], bad].concat();
        let text: Vec<String> = text.into_iter().filter(|t| !t.is_empty()).collect();
        self.say(Err(text.join(". ")));
    }

    /// A plugin that was looked at: the person decides.
    pub fn review(&mut self, plugin: Plugin, from: String) {
        self.form = None;
        self.incoming = Some((plugin, from));
        self.top = 0;
    }

    /// A plugin is there now, off.
    pub fn plugin_added(&mut self, folder: &str) {
        self.form = None;
        self.show(Tab::Plugins);
        self.goal = Some(Item::Plugin(folder.into()));
        self.say(Ok("Added, off. Turn it on when you want it".into()));
    }

    fn unfold(&mut self, i: Item) {
        self.open = Some(i.top());
        self.cursor = Some(i);
        self.follow = true;
    }

    /// When the message goes away.
    pub fn wake(&self) -> Option<Duration> {
        let (_, at) = self.message.as_ref()?;
        Some(NOTE_FOR.saturating_sub(at.elapsed()))
    }

    fn short(&self, p: &Path) -> String {
        match p.strip_prefix(&self.home) {
            Ok(d) if d.as_os_str().is_empty() => "~".into(),
            Ok(d) => format!("~/{}", d.display()),
            Err(_) => p.display().to_string(),
        }
    }

    fn here(&self) -> Vec<Agent> {
        self.agents.clone().unwrap_or(Agent::ALL.into())
    }

    // ── What is listed ──────────────────────────────────────────────────

    fn wanted(&self, texts: &[&str]) -> bool {
        let words = self.filter.text().to_lowercase();
        let all = texts.join(" ").to_lowercase();
        words.split_whitespace().all(|w| all.contains(w))
    }

    fn groups(&self) -> Vec<Item> {
        let Some(d) = &self.data else {
            return Vec::new();
        };
        match self.tab {
            Tab::Mcp => {
                let all = d.servers.iter();
                let all = all.filter(|s| self.wanted(&[&s.name, &s.shown.address]));
                let mut all: Vec<Item> = all.map(|s| Item::Server(s.name.clone())).collect();
                all.dedup();
                all
            }
            Tab::Skills => {
                let all = d.skills.iter();
                let all = all.filter(|s| self.wanted(&[&s.name, &s.about]));
                all.map(|s| Item::Skill(s.key.clone())).collect()
            }
            Tab::Plugins => {
                let all = d.plugins.iter();
                let all = all.filter(|p| self.wanted(&[&p.name, &p.id, &p.about]));
                all.map(|p| Item::Plugin(p.folder.clone())).collect()
            }
        }
    }

    fn parts(&self, of: &Item) -> Vec<Item> {
        match of {
            Item::Server(n) => {
                let all = self.entries(n).into_iter();
                all.map(|s| Item::Entry((s.name.clone(), s.agent, s.scope)))
                    .collect()
            }
            Item::Skill(key) => {
                let places = self.skill(key).map_or(&[][..], |s| &s.places);
                places
                    .iter()
                    .map(|p| Item::Place(key.clone(), p.dir.clone()))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn items(&self) -> Vec<Item> {
        let mut out = Vec::new();
        for g in self.groups() {
            let open = self.open.as_ref() == Some(&g);
            let parts = if open { self.parts(&g) } else { Vec::new() };
            out.push(g);
            out.extend(parts);
        }
        out
    }

    fn entries(&self, name: &str) -> Vec<&Server> {
        let all = self.data.iter().flat_map(|d| &d.servers);
        all.filter(|s| s.name == name).collect()
    }

    fn skill(&self, key: &Path) -> Option<&Skill> {
        self.data.as_ref()?.skills.iter().find(|s| s.key == key)
    }

    /// What the buttons are about: the part at the cursor, or the only one.
    fn target(&self) -> Option<Item> {
        let at = self.cursor.clone()?;
        match &at {
            Item::Server(_) | Item::Skill(_) => {
                let mut parts = self.parts(&at);
                (parts.len() == 1).then(|| parts.remove(0))
            }
            _ => Some(at),
        }
    }

    fn server(&self) -> Option<&Server> {
        let Some(Item::Entry((n, a, sc))) = self.target() else {
            return None;
        };
        let mut all = self.entries(&n).into_iter();
        all.find(|s| (s.agent, s.scope) == (a, sc))
    }

    fn plugin(&self) -> Option<&Plugin> {
        let Some(Item::Plugin(f)) = &self.cursor else {
            return None;
        };
        let all = &self.data.as_ref()?.plugins;
        all.iter().find(|p| p.folder == *f)
    }

    // ── Keys ────────────────────────────────────────────────────────────

    pub fn key(&mut self, k: &Key) {
        self.message = None;
        self.goal = None;
        let ctrl = k.mods & m::CTRL != 0;
        if ctrl && matches!(k.key, K::Char(c) if latin(c) == 'c') {
            return self.cmds.push(Cmd::Quit);
        }
        match std::mem::replace(&mut self.mode, Mode::Browse) {
            Mode::Browse if self.form.is_some() => self.form_key(k),
            Mode::Browse if self.incoming.is_some() => self.review_key(k),
            Mode::Browse if self.filtering => self.filter_key(k),
            Mode::Browse => self.browse(k),
            Mode::Help(_) | Mode::Note(_) => {}
            Mode::Ask(a) => {
                if is_yes(k) {
                    self.agree(a.cmd);
                }
            }
            Mode::Pick(mut p) => {
                let last = p.list.len().saturating_sub(1);
                match &k.key {
                    K::Up => p.sel = p.sel.saturating_sub(1),
                    K::Down => p.sel = (p.sel + 1).min(last),
                    K::Enter => return self.pick(p),
                    K::Char(c) if c.to_digit(10).is_some_and(|d| d > 0) => {
                        p.sel = c.to_digit(10).unwrap_or(1) as usize - 1;
                        if p.sel <= last {
                            return self.pick(p);
                        }
                        p.sel = last;
                    }
                    _ => return,
                }
                self.mode = Mode::Pick(p);
            }
        }
    }

    fn agree(&mut self, cmd: Option<Cmd>) {
        match cmd {
            Some(c) => self.cmds.push(c),
            None => self.form = None,
        }
    }

    fn pick(&mut self, mut p: Pick) {
        if p.sel < p.list.len() {
            self.mode = match p.list.swap_remove(p.sel).1 {
                Ok(ask) => Mode::Ask(ask),
                Err(why) => Mode::Note(why),
            };
        }
    }

    fn filter_key(&mut self, k: &Key) {
        match &k.key {
            K::Esc => {
                self.filter.set("");
                self.filtering = false;
            }
            K::Enter | K::Down | K::Up | K::Tab => self.filtering = false,
            _ => {
                edit_key(&mut self.filter, k);
                (self.index, self.cursor, self.top) = (0, None, 0);
            }
        }
        self.follow = true;
    }

    fn browse(&mut self, k: &Key) {
        let cmd = k.mods & m::SUPER != 0;
        let page = self.body().saturating_sub(2).max(1) as isize;
        let c = match &k.key {
            K::Up if cmd => return self.go(0),
            K::Down if cmd => return self.go(usize::MAX),
            K::Up => return self.go(self.index.saturating_sub(1)),
            K::Down => return self.go(self.index + 1),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Home => return self.go(0),
            K::End => return self.go(usize::MAX),
            K::Tab => {
                let step = if k.mods & m::SHIFT != 0 { 2 } else { 1 };
                return self.show(Tab::ALL[(self.tab as usize + step) % 3]);
            }
            K::Right => return self.fold(false),
            K::Esc if !self.filter.is_empty() => return self.filter.set(""),
            K::Left | K::Esc => return self.fold(true),
            K::Enter => '\n',
            K::Backspace | K::Delete => 'd',
            K::F(1) => '?',
            K::Char(c) if cmd && latin(*c) == 'c' => 'y',
            K::Char(c) if k.mods & (m::SUPER | m::CTRL) == 0 => {
                let typed = k.text.as_deref().and_then(|t| t.chars().next());
                latin(typed.unwrap_or(*c))
            }
            _ => return,
        };
        self.letter(c);
    }

    fn go(&mut self, to: usize) {
        let items = self.items();
        self.index = to.min(items.len().saturating_sub(1));
        self.cursor = items.into_iter().nth(self.index);
        self.follow = true;
    }

    fn fold(&mut self, away: bool) {
        let Some(top) = self.cursor.as_ref().map(Item::top) else {
            return;
        };
        if away {
            self.open = None;
            self.cursor = Some(top);
        } else {
            self.open = Some(top);
        }
        self.follow = true;
    }

    fn letter(&mut self, c: char) {
        match c {
            '1' => return self.show(Tab::Mcp),
            '2' => return self.show(Tab::Skills),
            '3' => return self.show(Tab::Plugins),
            'j' => return self.go(self.index + 1),
            'k' => return self.go(self.index.saturating_sub(1)),
            '/' => return self.filtering = true,
            'r' => return self.cmds.push(Cmd::Refresh),
            '?' => return self.mode = Mode::Help(0),
            'q' => return self.cmds.push(Cmd::Quit),
            '\n' => {
                let top = self.cursor.as_ref().map(Item::top);
                return self.fold(top.is_some() && self.open == top);
            }
            'n' => match self.tab {
                Tab::Mcp => return self.fill_in(What::Server),
                Tab::Plugins => return self.fill_in(What::New),
                Tab::Skills => return,
            },
            'a' if self.tab == Tab::Plugins => return self.fill_in(What::Bring),
            _ => {}
        }
        if self.cursor.is_none() {
            return;
        }
        if self.target().is_none() {
            // It has several: one of them has to be at the cursor.
            if "cpoyd".contains(c) {
                self.fold(false);
                self.say(Ok("Choose one of them first".into()));
            }
            return;
        }
        if self.busy.is_some() && "cpd ".contains(c) {
            return self.say(Ok("One thing at a time".into()));
        }
        match self.tab {
            Tab::Mcp => self.server_letter(c),
            Tab::Skills => self.skill_letter(c),
            Tab::Plugins => self.plugin_letter(c),
        }
    }

    fn server_letter(&mut self, c: char) {
        let Some(s) = self.server().cloned() else {
            return;
        };
        let which = (s.name.clone(), s.agent, s.scope);
        let who = s.agent.name();
        match c {
            'o' => self.cmds.push(Cmd::Open(s.file, s.line)),
            'y' => {
                self.cmds.push(Cmd::Copy(s.shown.address));
                self.say(Ok("Copied, without its secrets".into()));
            }
            'c' if !change::checkable(s.agent) => {
                self.say(Err(format!("{who} has no command to check one server")));
            }
            'c' => self.cmds.push(Cmd::Check(which)),
            'd' => match change::removable(s.agent, s.scope) {
                Err(why) => self.say(Err(why.into())),
                Ok(()) => {
                    let file = self.short(&s.file);
                    let mut lines = vec![format!("It goes out of {file}.")];
                    if !(s.shown.env.is_empty() && s.shown.headers.is_empty()) {
                        lines.push("Its values are only there: they are lost.".into());
                    }
                    self.mode = Mode::Ask(Ask {
                        title: format!("Remove {} from {who}?", q(&s.name)),
                        lines,
                        yes: "Remove",
                        cmd: Some(Cmd::RemoveServer(which)),
                    });
                }
            },
            'p' => self.mode = Mode::Pick(self.server_copies(&s)),
            _ => {}
        }
    }

    fn server_copies(&self, s: &Server) -> Pick {
        let there = self.entries(&s.name);
        let files = self.data.iter().flat_map(|d| &d.files);
        let here = self.here();
        let mut list = Vec::new();
        for (agent, scope, file) in files {
            let same = there.iter().any(|t| (t.agent, t.scope) == (*agent, *scope));
            // What never works isn't offered.
            let never = matches!(agent, Agent::Codex) && *scope != Scope::User;
            if same || never || !here.contains(agent) {
                continue;
            }
            let title = format!("{}, {}", agent.name(), scope.word());
            let ask = match change::copy_refusal(s.agent, *agent, *scope, &s.shown) {
                Some(why) => Err(format!("Not to {}: {why}", agent.name())),
                None => {
                    let mut lines = vec![format!("It is written to {}.", self.short(file))];
                    lines.extend(self.values_note(&[*agent], *scope, &s.shown));
                    if !s.shown.rest.is_empty() {
                        let rest = s.shown.rest.join(", ");
                        lines.push(format!("Not taken over: {rest}."));
                    }
                    Ok(Ask {
                        title: format!("Copy {} to {}?", q(&s.name), agent.name()),
                        lines,
                        yes: "Copy",
                        cmd: Some(Cmd::CopyServer(
                            (s.name.clone(), s.agent, s.scope),
                            *agent,
                            *scope,
                        )),
                    })
                }
            };
            list.push((title, ask));
        }
        Pick {
            title: format!("Copy {} to", q(&s.name)),
            list,
            sel: 0,
        }
    }

    /// What somebody should know about the values before they are written.
    fn values_note(&self, agents: &[Agent], scope: Scope, s: &super::look::Shown) -> Vec<String> {
        let mut out = Vec::new();
        let all: Vec<&str> = s.env.iter().chain(&s.headers).map(String::as_str).collect();
        if !all.is_empty() {
            out.push(format!("With the values of {}.", all.join(", ")));
            if scope == Scope::Project {
                out.push("Others get that file with the project: the values too.".into());
            }
            let seen: Vec<Agent> = agents
                .iter()
                .filter(|a| **a != Agent::Claude)
                .copied()
                .collect();
            if !seen.is_empty() {
                let who: Vec<String> = seen.iter().map(|a| a.name()).collect();
                let get = if who.len() == 1 { "gets" } else { "get" };
                out.push(format!(
                    "{} {get} them as arguments: for a moment other programs could see them.",
                    listed(&who)
                ));
            }
        }
        if s.kind != super::look::Kind::Command && agents.contains(&Agent::Codex) {
            out.push("Codex may open the browser to sign in.".into());
        }
        out
    }

    fn skill_letter(&mut self, c: char) {
        let Some(Item::Place(key, dir)) = self.target() else {
            return;
        };
        let Some(s) = self.skill(&key).cloned() else {
            return;
        };
        match c {
            'o' => self.cmds.push(Cmd::Open(dir.join("SKILL.md"), 1)),
            'y' => {
                self.cmds.push(Cmd::Copy(dir.display().to_string()));
                self.say(Ok("Copied its folder".into()));
            }
            'p' => {
                let folder = key.file_name().unwrap_or_default().to_owned();
                let has = s.agents();
                let folders = self.data.iter().flat_map(|d| &d.folders);
                let here = self.here();
                let list = folders
                    .filter(|(a, ..)| here.contains(a) && !has.contains(a))
                    .map(|(a, project, root)| {
                        let to = root.join(&folder);
                        let scope = if *project {
                            "this project"
                        } else {
                            "all projects"
                        };
                        let ask = Ask {
                            title: format!("Copy {} to {}?", q(&s.name), a.name()),
                            lines: vec![
                                format!("A copy of the folder goes to {}.", self.short(&to)),
                                "A change to one of them doesn't change the other.".into(),
                            ],
                            yes: "Copy",
                            cmd: Some(Cmd::CopySkill(dir.clone(), to)),
                        };
                        (format!("{}, {scope}", a.name()), Ok(ask))
                    });
                let list: Vec<_> = list.collect();
                if list.is_empty() {
                    let all = "Every agent on this computer has it already";
                    return self.say(Ok(all.into()));
                }
                self.mode = Mode::Pick(Pick {
                    title: format!("Copy {} to", q(&s.name)),
                    list,
                    sel: 0,
                });
            }
            'd' => {
                let link = s.places.iter().any(|p| p.dir == dir && p.link);
                let mut lines = Vec::new();
                if link {
                    lines.push(format!("Only the link {} goes.", self.short(&dir)));
                    lines.push(format!("The skill stays in {}.", self.short(&key)));
                } else {
                    lines.push(format!("The folder {} goes there.", self.short(&dir)));
                    let links = s.places.iter().filter(|p| p.link);
                    let links: Vec<String> = links.map(|p| self.short(&p.dir)).collect();
                    if !links.is_empty() {
                        lines.push(format!(
                            "Links to it lead nowhere then: {}.",
                            links.join(", ")
                        ));
                    }
                }
                if s.ours {
                    lines.push(
                        "It is Ringmaster's own: it comes back at the next start while \
                         another one of them is there."
                            .into(),
                    );
                }
                self.mode = Mode::Ask(Ask {
                    title: format!("Move {} to the Trash?", q(&s.name)),
                    lines,
                    yes: "Move to Trash",
                    cmd: Some(Cmd::TrashSkill(dir)),
                });
            }
            _ => {}
        }
    }

    fn plugin_letter(&mut self, c: char) {
        let Some(p) = self.plugin().cloned() else {
            return;
        };
        let file = self.data.as_ref().map(|d| self.short(&d.off_file));
        let file = file.unwrap_or_default();
        match c {
            'o' => self.cmds.push(Cmd::Folder(p.root)),
            'e' => {
                let file = crate::daemon::plugins::MANIFEST;
                self.cmds.push(Cmd::Open(p.root.join(file), 1));
            }
            'y' => {
                self.cmds.push(Cmd::Copy(p.root.display().to_string()));
                self.say(Ok("Copied its folder".into()));
            }
            ' ' if p.id.is_empty() => {
                self.say(Err(format!("It is broken: {}", p.problems.join("; "))));
            }
            ' ' => {
                let on = !p.on;
                let mut lines = Vec::new();
                if on {
                    let n = p.adds.len();
                    let what = if n == 1 { "command" } else { "commands" };
                    lines.push(format!(
                        "It may run {n} {what} on this computer, with everything you may do:"
                    ));
                    let most = 6;
                    lines.extend(
                        p.adds
                            .iter()
                            .take(most)
                            .map(|a| format!("· {} {}: {}", word(a.what), a.title, a.command)),
                    );
                    if n > most {
                        lines.push(format!("· and {} more, listed below it", n - most));
                    }
                } else {
                    lines.push("Its actions, panes and hooks go; its folder stays.".into());
                }
                lines.push(format!("That is noted in {file}."));
                self.mode = Mode::Ask(Ask {
                    title: format!("Turn {} {}?", q(&p.name), if on { "on" } else { "off" }),
                    lines,
                    yes: if on { "Turn On" } else { "Turn Off" },
                    cmd: Some(Cmd::Turn(p.folder, on)),
                });
            }
            'd' => {
                let line = match &p.link {
                    Some(real) => format!(
                        "Only the link {} goes. Its folder stays: {}.",
                        self.short(&p.root),
                        self.short(real)
                    ),
                    None => format!("The folder {} goes to the Trash.", self.short(&p.root)),
                };
                self.mode = Mode::Ask(Ask {
                    title: format!("Remove {}?", q(&p.name)),
                    lines: vec![line],
                    yes: "Remove",
                    cmd: Some(Cmd::RemovePlugin(p.folder)),
                });
            }
            _ => {}
        }
    }

    // ── A plugin that wants in ──────────────────────────────────────────

    fn review_key(&mut self, k: &Key) {
        let page = self.body().saturating_sub(2).max(1) as isize;
        let yes = match &k.key {
            K::Up => return self.scroll(-1),
            K::Down => return self.scroll(1),
            K::PageUp => return self.scroll(-page),
            K::PageDown => return self.scroll(page),
            K::Esc => false,
            K::Enter => true,
            K::Char(c) => match latin(*c) {
                'y' => true,
                'n' | 'q' => false,
                _ => return,
            },
            _ => return,
        };
        if self.busy.is_none() {
            self.incoming = None;
            self.top = 0;
            self.cmds.push(Cmd::Take(yes));
        }
    }

    // ── The form ────────────────────────────────────────────────────────

    fn fill_in(&mut self, what: What) {
        self.top = 0;
        self.form = Some(Form {
            what,
            name: Field::default(),
            address: Field::default(),
            values: Field::default(),
            agents: self.here(),
            scope: Scope::User,
            at: Part::Name,
        });
    }

    fn form_parts(&self) -> Vec<Part> {
        match &self.form {
            Some(f) if f.what == What::Server => {
                let mut all = vec![Part::Name, Part::Address, Part::Values];
                all.extend(self.here().into_iter().map(Part::Agent));
                all.extend([Part::Scope, Part::Save]);
                all
            }
            _ => vec![Part::Name, Part::Save],
        }
    }

    fn cols(&self) -> usize {
        self.size.0.saturating_sub(LABEL + 4).clamp(16, 90)
    }

    fn form_key(&mut self, k: &Key) {
        let cols = self.cols();
        let Some(f) = &mut self.form else { return };
        let at = f.at;
        let cmd = k.mods & m::SUPER != 0;
        let shift = k.mods & m::SHIFT != 0;
        self.follow = true;
        match &k.key {
            K::Esc if f.touched() => {
                self.mode = Mode::Ask(Ask {
                    title: "Close without adding it?".into(),
                    lines: vec!["What you wrote is lost.".into()],
                    yes: "Close",
                    cmd: None,
                });
            }
            K::Esc => self.form = None,
            K::Tab => self.next(!shift),
            K::Enter if cmd => self.save(),
            K::Enter if at == Part::Values => f.values.insert("\n"),
            K::Enter if f.what != What::Server => self.save(),
            K::Enter if matches!(at, Part::Name | Part::Address) => self.next(true),
            K::Enter => self.press_part(at),
            K::Left | K::Right if at == Part::Scope => self.other_scope(k.key == K::Right),
            K::Char(' ') if f.text(at).is_none() => self.press_part(at),
            K::Up | K::Down => {
                let down = k.key == K::Down;
                let inside = f.text(at).is_some_and(|t| vertical(t, cols, down, shift));
                if !inside {
                    self.next(down);
                }
            }
            K::Char(c) if cmd && latin(*c) == 'c' => {
                // Values don't leave the form.
                if at != Part::Values {
                    let text = f.text(at).map(|t| t.selected().to_string());
                    self.cmds.extend(text.map(Cmd::Copy));
                }
            }
            _ => {
                if let Some(t) = f.text(at) {
                    edit_key(t, k);
                }
            }
        }
    }

    pub fn paste(&mut self, text: &str) {
        if !matches!(self.mode, Mode::Browse) {
            return;
        }
        let line = || text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(f) = &mut self.form {
            let at = f.at;
            if let Some(t) = f.text(at) {
                match at {
                    Part::Values => t.insert(text),
                    _ => t.insert(&line()),
                }
                self.follow = true;
            }
        } else if self.filtering {
            self.filter.insert(&line());
        }
    }

    fn next(&mut self, down: bool) {
        let all = self.form_parts();
        let Some(f) = &mut self.form else { return };
        let i = all.iter().position(|p| *p == f.at).unwrap_or(0);
        let step = if down { 1 } else { all.len() - 1 };
        f.at = all[(i + step) % all.len()];
    }

    fn press_part(&mut self, p: Part) {
        let Some(f) = &mut self.form else { return };
        f.at = p;
        match p {
            Part::Agent(a) => match f.agents.iter().position(|x| *x == a) {
                Some(i) => {
                    f.agents.remove(i);
                }
                None => {
                    f.agents.push(a);
                    f.agents.sort();
                }
            },
            Part::Scope => self.other_scope(true),
            Part::Save => self.save(),
            _ => {}
        }
    }

    fn other_scope(&mut self, on: bool) {
        let Some(f) = &mut self.form else { return };
        if self.project.is_none() {
            return self.say(Ok(
                "Open this in a project's space to add one only for it".into()
            ));
        }
        let n = Scope::ALL.len();
        let i = Scope::ALL.iter().position(|s| *s == f.scope).unwrap_or(0);
        f.scope = Scope::ALL[(i + if on { 1 } else { n - 1 }) % n];
    }

    fn save(&mut self) {
        if self.busy.is_some() {
            return self.say(Ok("One thing at a time".into()));
        }
        let Some(f) = &self.form else { return };
        let name = f.name.text().trim().to_string();
        let ask = match f.what {
            What::Bring if name.is_empty() => {
                Err((Part::Name, "It needs a folder or a Git address".into()))
            }
            // It only looks; the person decides then.
            What::Bring => return self.cmds.push(Cmd::Bring(name)),
            What::New => self.ask_new(&name).map_err(|e| (Part::Name, e)),
            What::Server => self.ask_add(f, name),
        };
        match ask {
            Ok(a) => self.mode = Mode::Ask(a),
            Err((wrong, e)) => {
                // The caret goes to what has to change.
                if let Some(f) = &mut self.form {
                    f.at = wrong;
                }
                self.say(Err(e));
            }
        }
    }

    fn ask_new(&self, id: &str) -> Result<Ask, String> {
        if !crate::daemon::plugins::valid_id(id, true) || id.starts_with('.') {
            return Err("An id has letters, digits, . - _ and :, like me.tools".into());
        }
        let off = self
            .data
            .as_ref()
            .map(|d| d.off_file.with_file_name("plugins"));
        let folder = self.short(&off.unwrap_or_default().join(id));
        Ok(Ask {
            title: format!("Make the plugin {}?", q(id)),
            lines: vec![
                format!("A folder with an example goes to {folder}."),
                "It is off until you turn it on.".into(),
            ],
            yes: "Make It",
            cmd: Some(Cmd::NewPlugin(id.into())),
        })
    }

    fn ask_add(&self, f: &Form, name: String) -> Result<Ask, (Part, String)> {
        if let Some(e) = change::name_problem(&name) {
            return Err((Part::Name, e.into()));
        }
        let typed = change::typed(f.address.text(), f.values.text());
        // Without the values it is the address that is wrong, or nothing.
        let wrong = match change::typed(f.address.text(), "") {
            Err(_) => Part::Address,
            Ok(_) => Part::Values,
        };
        let shown = typed.map_err(|e| (wrong, e))?.show();
        if f.agents.is_empty() {
            return Err((
                Part::Agent(Agent::Claude),
                "Choose at least one agent".into(),
            ));
        }
        let there = self.entries(&name);
        let mut files = Vec::new();
        for a in &f.agents {
            if let Some(why) = change::refusal(*a, f.scope, &shown) {
                return Err((Part::Agent(*a), format!("Not for {}: {why}", a.name())));
            }
            if there.iter().any(|s| (s.agent, s.scope) == (*a, f.scope)) {
                let text = format!("{} has a server {} there already", a.name(), q(&name));
                return Err((Part::Name, text));
            }
            let all = self.data.iter().flat_map(|d| &d.files);
            let mut all = all.filter(|(x, s, _)| (*x, *s) == (*a, f.scope));
            files.extend(all.next().map(|(.., file)| self.short(file)));
        }
        let mut lines = vec![
            shown.address.clone(),
            format!("It is written to {}.", listed(&files)),
        ];
        lines.extend(self.values_note(&f.agents, f.scope, &shown));
        Ok(Ask {
            title: format!("Add {} for {}?", q(&name), names(&f.agents)),
            lines,
            yes: "Add",
            cmd: Some(Cmd::Add(Draft {
                name,
                address: f.address.text().into(),
                values: f.values.text().into(),
                agents: f.agents.clone(),
                scope: f.scope,
            })),
        })
    }

    // ── Mouse ───────────────────────────────────────────────────────────

    pub fn mouse(&mut self, kind: MouseKind, col: usize, row: usize) {
        self.mouse = Some((col, row));
        let wheel = match kind {
            MouseKind::WheelDown => 3,
            MouseKind::WheelUp => -3,
            MouseKind::Press => 0,
            _ => return,
        };
        if wheel != 0 {
            return match &mut self.mode {
                Mode::Help(top) => *top = top.saturating_add_signed(wheel / 3),
                Mode::Browse => self.scroll(wheel),
                _ => {}
            };
        }
        let double = self.presses.again(col, row);
        let mut hits = self.hits.iter().rev();
        let hit = hits.find(|(r, c, _)| *r == row && c.contains(&col));
        let hit = hit.map(|h| h.2.clone());
        if !matches!(self.mode, Mode::Browse) {
            // The second half of a double click answers nothing.
            if !double {
                self.click_over(hit);
            }
            return;
        }
        self.message = None;
        match hit {
            Some(Hit::Key(c)) => self.key(&press(c)),
            Some(Hit::Tab(t)) => self.show(t),
            Some(Hit::Item(i)) => {
                self.filtering = false;
                self.go(i);
                if self.cursor.as_ref().is_some_and(|c| c.top() == *c) {
                    self.letter('\n');
                }
            }
            Some(Hit::Part(p, r, x)) => {
                let cols = self.cols();
                let Some(f) = &mut self.form else { return };
                let Some(t) = f.text(p) else {
                    return self.press_part(p);
                };
                let shown = match p {
                    Part::Values => conceal(t.text()),
                    _ => t.text().to_string(),
                };
                let rows = prose(&shown, cols);
                let r = rows.get(r).or(rows.last()).cloned().unwrap_or(0..0);
                let to = byte_at(&shown, &r, col.saturating_sub(x));
                t.place(across(&shown, t.text(), to), false);
                f.at = p;
            }
            Some(Hit::Choice(_) | Hit::Nothing) | None => {}
        }
    }

    /// A click while something lies over the list.
    fn click_over(&mut self, hit: Option<Hit>) {
        match std::mem::replace(&mut self.mode, Mode::Browse) {
            Mode::Help(_) => {
                if let Some(Hit::Key(c)) = hit {
                    self.key(&press(c));
                }
            }
            Mode::Ask(a) => match hit {
                Some(Hit::Choice(0)) => self.agree(a.cmd),
                Some(Hit::Nothing) => self.mode = Mode::Ask(a),
                _ => {}
            },
            Mode::Pick(mut p) => match hit {
                Some(Hit::Choice(i)) => {
                    p.sel = i;
                    self.pick(p);
                }
                Some(Hit::Nothing) => self.mode = Mode::Pick(p),
                _ => {}
            },
            _ => {}
        }
    }

    fn body(&self) -> usize {
        self.size.1.saturating_sub(3).max(1)
    }

    fn scroll(&mut self, by: isize) {
        let most = self.total.saturating_sub(self.body());
        self.top = self.top.saturating_add_signed(by).min(most);
    }

    // ── Drawing ─────────────────────────────────────────────────────────

    /// The rows of the screen and the caret's place (column, row).
    pub fn draw(&mut self, w: usize, h: usize) -> (Vec<String>, Option<(usize, usize)>) {
        let h = h.max(4);
        self.size = (w, h);
        if self.wake() == Some(Duration::ZERO) {
            self.message = None;
        }
        // The cursor stays on what it is on, wherever that is now.
        let items = self.items();
        match items.iter().position(|i| Some(i) == self.cursor.as_ref()) {
            Some(i) => self.index = i,
            None => {
                self.index = self.index.min(items.len().saturating_sub(1));
                self.cursor = items.get(self.index).cloned();
            }
        }
        self.hits.clear();
        let mut caret = None;
        let mut rows = vec![self.draw_head(w), self.draw_filter(w, &mut caret)];
        let page = match (&self.form, &self.incoming) {
            (Some(f), _) => Page::form(self, f, w),
            (_, Some((p, from))) => Page::review(self, p, from, w),
            _ => Page::list(self, w),
        };
        let Page {
            lines,
            here,
            caret: in_page,
            ..
        } = page;
        self.total = lines.len();
        let body = self.body();
        if std::mem::take(&mut self.follow) {
            if here.start < self.top {
                self.top = here.start;
            } else if here.end > self.top + body {
                self.top = (here.end - body).min(here.start);
            }
        }
        self.scroll(0);
        let in_page = in_page.filter(|(_, r)| (self.top..self.top + body).contains(r));
        let caret = in_page
            .map(|(x, r)| (x, r - self.top + rows.len()))
            .or(caret);
        for line in lines.into_iter().skip(self.top).take(body) {
            let row = rows.len();
            let hits = line.hits.into_iter().map(|(c, hit)| (row, c, hit));
            self.hits.extend(hits);
            rows.push(line.text);
        }
        rows.resize_with(h - 1, || Ink::new(w).done(None));
        rows.push(self.draw_foot(w, h - 1));
        let over = !matches!(self.mode, Mode::Browse);
        if over {
            self.hits.clear();
            self.draw_over(&mut rows, w);
        }
        let lights = |h: &Hit| {
            !matches!(
                h,
                Hit::Nothing | Hit::Part(Part::Name | Part::Address | Part::Values, ..)
            )
        };
        light(&mut rows, &self.hits, self.mouse, &self.colors, lights);
        (rows, caret.filter(|_| !over))
    }

    fn draw_over(&mut self, rows: &mut [String], w: usize) {
        if let Mode::Help(top) = &mut self.mode {
            let hits = put_help(rows, w, &self.colors, KEYS, top);
            let hits = hits.into_iter().map(|(r, c, k)| (r, c, Hit::Key(k)));
            return self.hits.extend(hits);
        }
        let cols = w.saturating_sub(12).clamp(12, 84);
        let wrapped = |text: &str| -> Vec<Entry> {
            prose(text, cols)
                .into_iter()
                .map(|r| Entry {
                    left: text[r].trim_end().into(),
                    ..Entry::default()
                })
                .collect()
        };
        let choice = |left: String, right: &str, i: usize, lit: bool| Entry {
            left,
            right: right.into(),
            choice: Some(i),
            lit,
        };
        let height = rows.len().saturating_sub(4);
        let (title, list) = match &self.mode {
            Mode::Ask(a) => {
                let mut list: Vec<Entry> = a.lines.iter().flat_map(|l| wrapped(l)).collect();
                // The answers are never cut.
                if list.len() + 3 > height {
                    list.truncate(height.saturating_sub(4));
                    list.push(Entry {
                        left: "…".into(),
                        ..Entry::default()
                    });
                }
                list.push(Entry::default());
                list.push(choice(a.yes.into(), "y or ↩", 0, true));
                list.push(choice("Cancel".into(), "Esc", 1, false));
                (a.title.clone(), list)
            }
            Mode::Note(text) => {
                let mut list = wrapped(text);
                list.truncate(height.saturating_sub(2).max(1));
                list.push(Entry::default());
                list.push(choice("OK".into(), "↩", 0, true));
                ("That didn't work".into(), list)
            }
            Mode::Pick(p) => {
                let list = p.list.iter().enumerate().map(|(i, (left, ask))| {
                    let right = if ask.is_ok() { "" } else { "not possible" };
                    choice(format!("{} {left}", i + 1), right, i, i == p.sel)
                });
                let mut list: Vec<Entry> = list.collect();
                if list.is_empty() {
                    list = wrapped("It is everywhere it can be already.");
                }
                (p.title.clone(), list)
            }
            Mode::Browse | Mode::Help(_) => return,
        };
        let title = head(&title, cols + 4);
        let (hits, _) = overlay(rows, w, &self.colors, Title::Text(&title), list);
        // A click on the text of a question leaves it open.
        if let (Some(first), Some((_, c, _))) = (hits.first().map(|h| h.0), hits.first()) {
            let c = c.clone();
            self.hits
                .extend((0..first).map(|r| (r, c.clone(), Hit::Nothing)));
        }
        let hits = hits.into_iter().map(|(r, c, i)| (r, c, Hit::Choice(i)));
        self.hits.extend(hits);
    }

    fn draw_head(&mut self, w: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Some(f) = &self.form {
            let title = match f.what {
                What::Server => " New MCP server",
                What::Bring => " Add a plugin",
                What::New => " New plugin",
            };
            ink.put(&head(title, w.saturating_sub(1)), "1", bg);
            return ink.done(bg);
        }
        if let Some((p, _)) = &self.incoming {
            ink.put(
                &head(&format!(" Add {}?", p.name), w.saturating_sub(1)),
                "1",
                bg,
            );
            return ink.done(bg);
        }
        let lit = Some(mix(self.colors.bg, self.colors.fg, 0.24));
        let count = |t: Tab| {
            let d = self.data.as_ref()?;
            Some(match t {
                Tab::Mcp => {
                    let mut all: Vec<&str> = d.servers.iter().map(|s| s.name.as_str()).collect();
                    all.dedup();
                    all.len()
                }
                Tab::Skills => d.skills.len(),
                Tab::Plugins => d.plugins.len(),
            })
        };
        // The numbers go first in a narrow pane.
        let wide = w >= 52;
        for t in Tab::ALL {
            let n = count(t).filter(|_| wide);
            let n = n.map_or(String::new(), |n| format!(" {n}"));
            let from = ink.col;
            let here = t == self.tab;
            let (code, at) = if here { ("1", lit) } else { (DIM, bg) };
            let title = if wide {
                t.title()
            } else {
                t.title().trim_end_matches(" Servers")
            };
            ink.put(&format!("  {title}{n}  "), code, at);
            self.hits.push((0, from..ink.col, Hit::Tab(t)));
        }
        if let Some(p) = &self.project {
            let text = format!("{} ", head(p, 24));
            if ink.col + cells(&text) + 2 < w {
                ink.to(w - cells(&text), bg);
                ink.put(&text, DIM, bg);
            }
        }
        ink.done(bg)
    }

    fn draw_filter(&mut self, w: usize, caret: &mut Option<(usize, usize)>) -> String {
        let mut ink = Ink::new(w);
        let shown = self.form.is_none() && self.incoming.is_none();
        if !shown || !(self.filtering || !self.filter.is_empty()) {
            return ink.done(None);
        }
        ink.put("  Filter: ", DIM, None);
        let at = ink.col;
        ink.put(
            &head(self.filter.text(), w.saturating_sub(at + 2)),
            "1",
            None,
        );
        if self.filtering {
            let before = cells(&self.filter.text()[..self.filter.caret()]);
            *caret = Some(((at + before).min(w.saturating_sub(1)), 1));
        }
        self.hits.push((1, 0..w, Hit::Key('/')));
        ink.done(None)
    }

    fn draw_foot(&mut self, w: usize, row: usize) -> String {
        let bg = Some(mix(self.colors.bg, self.colors.fg, 0.07));
        let mut ink = Ink::new(w);
        if let Some((text, _)) = &self.message {
            put_message(&mut ink, w, text, ACCENT, bg);
            return ink.done(bg);
        }
        if let Some(what) = &self.busy {
            put_message(&mut ink, w, &format!("{what}…"), ACCENT, bg);
            return ink.done(bg);
        }
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        let part = |label: &str, key| Button::new(label, key, Hit::Part(Part::Save, 0, 0));
        let (list, more) = if let Some(f) = &self.form {
            let save = match f.what {
                What::Server => part("Add…", "⌘↩"),
                What::Bring => part("Look at It", "↩"),
                What::New => part("Make It…", "↩"),
            };
            (vec![save.main(), key("Cancel", "Esc", '\x1b')], None)
        } else if self.incoming.is_some() {
            let list = vec![
                key("Add, Turned Off", "↩", '\n').main(),
                key("Don't Add", "Esc", '\x1b'),
            ];
            (list, None)
        } else {
            let mut list = match self.tab {
                Tab::Mcp => vec![key("Add Server…", "n", 'n').main()],
                Tab::Skills => vec![],
                Tab::Plugins => vec![
                    key("New Plugin…", "n", 'n').main(),
                    key("Add From Folder or Git…", "a", 'a'),
                ],
            };
            list.extend([
                key("Filter", "/", '/'),
                key("Look Again", "r", 'r'),
                key("Help", "?", '?'),
                key("Close", "q", 'q'),
            ]);
            (list, Some(Hit::Key('?')))
        };
        let hits = put_buttons(&mut ink, &list, more, &self.colors, bg);
        self.hits.extend(hits.into_iter().map(|(c, h)| (row, c, h)));
        ink.done(bg)
    }
}

/// Columns before a field of the form.
const LABEL: usize = 14;

fn word(what: &str) -> &str {
    match what {
        "action" => "Action",
        "pane" => "Pane",
        "hook" => "On",
        _ => "Runs",
    }
}

/// `NAME=value` with the value hidden, sign for sign.
fn conceal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut hide = false;
    for c in text.chars() {
        match c {
            '\n' => hide = false,
            _ if hide => {
                out.push('•');
                continue;
            }
            '=' | ':' => hide = true,
            _ => {}
        }
        out.push(c);
    }
    out
}

/// A byte position in `a` as one in `b`, which has as many characters.
fn across(a: &str, b: &str, at: usize) -> usize {
    let n = a[..at].chars().count();
    b.char_indices().nth(n).map_or(b.len(), |(i, _)| i)
}

fn state_code(s: State) -> &'static str {
    match s {
        State::On => "32",
        State::Off => DIM,
        State::Asks | State::Untrusted => "33",
    }
}

struct Line {
    text: String,
    hits: Vec<(Range<usize>, Hit)>,
}

/// All rows; the screen shows a part of them.
struct Page<'a> {
    v: &'a View,
    w: usize,
    lines: Vec<Line>,
    /// The rows to keep in sight.
    here: Range<usize>,
    caret: Option<(usize, usize)>,
}

impl<'a> Page<'a> {
    fn new(v: &'a View, w: usize) -> Page<'a> {
        Page {
            v,
            w,
            lines: Vec::new(),
            here: 0..0,
            caret: None,
        }
    }

    fn put(&mut self, ink: Ink, bg: Option<crate::tui::Rgb>, hits: Vec<(Range<usize>, Hit)>) {
        let text = ink.done(bg);
        self.lines.push(Line { text, hits });
    }

    fn text(&mut self, from: usize, text: &str, code: &str) {
        for r in prose(text, self.w.saturating_sub(from + 2).max(8)) {
            let mut ink = Ink::new(self.w);
            ink.to(from, None);
            ink.put(text[r].trim_end(), code, None);
            self.put(ink, None, Vec::new());
        }
    }

    fn blank(&mut self) {
        self.put(Ink::new(self.w), None, Vec::new());
    }

    fn buttons(&mut self, from: usize, list: &[Button<Hit>]) {
        let mut ink = Ink::new(self.w);
        ink.to(from, None);
        let hits = put_buttons(&mut ink, list, None, &self.v.colors, None);
        self.put(ink, None, hits);
    }

    fn list(v: &'a View, w: usize) -> Page<'a> {
        let mut p = Page::new(v, w);
        let Some(d) = &v.data else {
            p.blank();
            p.text(2, "Looking…", DIM);
            return p;
        };
        for b in &d.bad[v.tab as usize] {
            p.text(2, &format!("{}: {}", v.short(&b.file), b.text), "31");
        }
        if !d.bad[v.tab as usize].is_empty() {
            p.text(
                2,
                "Ringmaster changes nothing in a file it can't read.",
                DIM,
            );
            p.blank();
        }
        let groups = v.groups();
        if groups.is_empty() {
            p.empty();
            return p;
        }
        let mut i = 0;
        for g in groups {
            let open = v.open.as_ref() == Some(&g);
            p.group(&g, i, open);
            i += 1;
            if open {
                let parts = v.parts(&g);
                for part in &parts {
                    p.part(part, i);
                    i += 1;
                }
                p.details(&g);
                p.blank();
            }
        }
        p
    }

    fn empty(&mut self) {
        let v = self.v;
        self.blank();
        if !v.filter.is_empty() {
            self.text(2, &format!("Nothing with {}", q(v.filter.text())), "1");
            self.blank();
            let all = Button::new("Show All", "Esc", Hit::Key('\x1b'));
            return self.buttons(1, &[all]);
        }
        let (title, text) = match v.tab {
            Tab::Mcp => (
                "No MCP servers yet",
                "An MCP server gives an agent more to work with, say a browser or your issue \
                 tracker. Add one here and choose who gets it: Claude Code, Codex, OpenCode.",
            ),
            Tab::Skills => (
                "No skills yet",
                "A skill is a folder with a SKILL.md that teaches an agent one kind of work. \
                 Agents read them from ~/.claude/skills and ~/.agents/skills, and from \
                 .claude/skills and .agents/skills of a project. `ring integration install \
                 claude` brings Ringmaster's own.",
            ),
            Tab::Plugins => (
                "No plugins yet",
                "A plugin is a folder with a ring-plugin.toml: actions for the palette, panes, \
                 and commands that run when an agent finishes or needs you. Start with an \
                 example, or add one from a folder or a Git address.",
            ),
        };
        self.text(2, title, "1");
        self.blank();
        self.text(2, text, DIM);
        self.blank();
        let list = match v.tab {
            Tab::Mcp => vec![Button::new("Add Server…", "n", Hit::Key('n')).main()],
            Tab::Skills => vec![],
            Tab::Plugins => vec![
                Button::new("New Plugin…", "n", Hit::Key('n')).main(),
                Button::new("Add From Folder or Git…", "a", Hit::Key('a')),
            ],
        };
        if !list.is_empty() {
            self.buttons(1, &list);
        }
    }

    /// A row of the list and, under it, what it is.
    fn group(&mut self, g: &Item, i: usize, open: bool) {
        let v = self.v;
        let lit = i == v.index;
        let bg = lit.then(|| mix(v.colors.bg, v.colors.fg, 0.12));
        let from = self.lines.len();
        // Dot, name, note beside it, at the right, below.
        let (dot, name, note, right, below) = match g {
            Item::Server(n) => {
                let all = v.entries(n);
                let mut agents: Vec<Agent> = all.iter().map(|s| s.agent).collect();
                agents.dedup();
                let best = [State::On, State::Asks, State::Untrusted, State::Off];
                let state = best.into_iter().find(|b| all.iter().any(|s| s.state == *b));
                let state = state.unwrap_or(State::Off);
                let note = if state == State::On { "" } else { state.word() };
                let below = all.first().map_or("", |s| s.shown.address.as_str());
                (
                    state_code(state),
                    n.clone(),
                    note.to_string(),
                    names(&agents),
                    below,
                )
            }
            Item::Skill(key) => {
                let Some(s) = v.skill(key) else { return };
                let mut notes = Vec::new();
                notes.extend(s.ours.then_some("Ringmaster's own"));
                notes.extend(s.places.iter().all(|p| p.project).then_some("project"));
                notes.extend(s.codex_off.then_some("off in Codex"));
                notes.extend(s.problem.is_some().then_some("a problem"));
                let code = if s.problem.is_some() { "33" } else { "32" };
                (
                    code,
                    s.name.clone(),
                    notes.join(", "),
                    names(&s.agents()),
                    s.about.as_str(),
                )
            }
            Item::Plugin(f) => {
                let all = v.data.iter().flat_map(|d| &d.plugins);
                let Some(p) = all.into_iter().find(|p| p.folder == *f) else {
                    return;
                };
                let (code, right) = match (p.id.is_empty(), p.on, p.problems.is_empty()) {
                    (true, ..) => ("31", "broken"),
                    (_, false, _) => (DIM, "off"),
                    (_, _, false) => ("33", "on, with problems"),
                    _ => ("32", "on"),
                };
                let below = match p.about.is_empty() {
                    true => p.problems.first().map_or("", String::as_str),
                    false => &p.about,
                };
                (code, p.name.clone(), p.version.clone(), right.into(), below)
            }
            _ => return,
        };
        let mut ink = Ink::new(self.w);
        ink.put(if open { " ▾ " } else { " ▸ " }, DIM, bg);
        ink.put(if dot == DIM { "○ " } else { "● " }, dot, bg);
        let room = self.w.saturating_sub(ink.col + 2);
        let beside = room > cells(&right) + 24;
        let left = if beside {
            room - cells(&right) - 2
        } else {
            room
        };
        ink.put(&head(&name, left), "1", bg);
        let spare = left.saturating_sub(cells(&name) + 2);
        if !note.is_empty() && spare > 6 {
            ink.put(&format!("  {}", head(&note, spare)), DIM, bg);
        }
        if beside {
            ink.to(self.w - cells(&right) - 2, bg);
            ink.put(&right, DIM, bg);
        }
        let all = 0..self.w;
        self.put(ink, bg, vec![(all.clone(), Hit::Item(i))]);
        let below: String = below.split_whitespace().collect::<Vec<_>>().join(" ");
        let second = match beside || right.is_empty() {
            true => below,
            false => format!("{right} · {below}"),
        };
        if !second.is_empty() {
            let mut ink = Ink::new(self.w);
            ink.to(5, bg);
            ink.put(&head(&second, room), DIM, bg);
            self.put(ink, bg, vec![(all, Hit::Item(i))]);
        }
        if lit {
            self.here = from..self.lines.len();
        }
    }

    /// One agent's entry, or one of a skill's folders.
    fn part(&mut self, part: &Item, i: usize) {
        let v = self.v;
        // The one the buttons are about.
        let lit = v.target().as_ref() == Some(part);
        let bg = lit.then(|| mix(v.colors.bg, v.colors.fg, 0.12));
        let (who, how, code, file) = match part {
            Item::Entry((n, a, sc)) => {
                let all = v.entries(n);
                let Some(s) = all.iter().find(|s| (s.agent, s.scope) == (*a, *sc)) else {
                    return;
                };
                let who = format!("{}, {}", a.name(), sc.word());
                (who, s.state.word(), state_code(s.state), v.short(&s.file))
            }
            Item::Place(key, dir) => {
                let all = v.skill(key).map_or(&[][..], |s| &s.places);
                let Some(p) = all.iter().find(|p| p.dir == *dir) else {
                    return;
                };
                let how = if p.link { "link" } else { "folder" };
                (names(&p.agents), how, DIM, v.short(dir))
            }
            _ => return,
        };
        let mut ink = Ink::new(self.w);
        ink.to(5, bg);
        ink.put(if lit { "▌ " } else { "  " }, ACCENT, bg);
        let wide = self.w >= 90;
        ink.put(&head(&who, self.w.saturating_sub(ink.col + 2)), "", bg);
        ink.to(if wide { 42 } else { ink.col + 2 }, bg);
        ink.put(how, code, bg);
        ink.to(if wide { 62 } else { ink.col + 2 }, bg);
        let room = self.w.saturating_sub(ink.col + 2);
        if room > 8 {
            ink.put(&crate::tui::tail(&file, room), DIM, bg);
        }
        let row = self.lines.len();
        self.put(ink, bg, vec![(0..self.w, Hit::Item(i))]);
        if i == v.index {
            self.here = row..row + 1;
        }
    }

    fn details(&mut self, g: &Item) {
        let v = self.v;
        let from = self.lines.len();
        // The buttons work on what is at the cursor.
        let ours = v.cursor.as_ref().is_some_and(|c| c.top() == *g);
        let key = |label: &str, key, c| Button::new(label, key, Hit::Key(c));
        let mut buttons = Vec::new();
        match g {
            Item::Server(n) => {
                let all = v.entries(n);
                let s = v.server().filter(|_| ours);
                let Some(s) = s.or(all.first().copied()) else {
                    return;
                };
                self.text(7, &s.shown.address, "");
                for (what, list) in [
                    ("Environment", &s.shown.env),
                    ("Headers", &s.shown.headers),
                    ("Also set", &s.shown.rest),
                ] {
                    if !list.is_empty() {
                        self.text(7, &format!("{what}: {}", list.join(", ")), DIM);
                    }
                }
                let why = match s.state {
                    State::Asks => "Claude Code asks about it when you start it in this project.",
                    State::Untrusted => "Codex reads it once you trust this project there.",
                    State::Off => "The agent keeps it, turned off.",
                    State::On => "",
                };
                if !why.is_empty() {
                    self.text(7, why, DIM);
                }
                if change::checkable(s.agent) {
                    buttons.push(key("Check", "c", 'c'));
                }
                buttons.extend([
                    key("Copy to Another Agent…", "p", 'p'),
                    key("Open File", "o", 'o'),
                ]);
                if change::removable(s.agent, s.scope).is_ok() {
                    buttons.push(key("Remove…", "d", 'd').danger());
                } else if ours && v.server().is_some() {
                    let why = change::removable(s.agent, s.scope).unwrap_err();
                    self.text(7, why, DIM);
                }
            }
            Item::Skill(k) => {
                let Some(s) = v.skill(k) else { return };
                if !s.about.is_empty() {
                    let about = s.about.split_whitespace().collect::<Vec<_>>().join(" ");
                    let cols = self.w.saturating_sub(10).max(8);
                    self.text(7, &head(&about, cols * 6), "");
                }
                if let Some(p) = &s.problem {
                    self.text(7, p, "33");
                }
                buttons.extend([
                    key("Open", "o", 'o'),
                    key("Copy to Another Agent…", "p", 'p'),
                    key("Move to Trash…", "d", 'd').danger(),
                ]);
            }
            Item::Plugin(_) => {
                let all = v.data.iter().flat_map(|d| &d.plugins);
                let mut all = all.into_iter();
                let Some(p) = all.find(|p| Item::Plugin(p.folder.clone()) == *g) else {
                    return;
                };
                self.plugin(p);
                if !p.id.is_empty() {
                    let turn = if p.on { "Turn Off…" } else { "Turn On…" };
                    let b = key(turn, "Space", ' ');
                    buttons.push(if p.on { b } else { b.main() });
                }
                buttons.extend([
                    key("Open Folder", "o", 'o'),
                    key("Edit", "e", 'e'),
                    key("Remove…", "d", 'd').danger(),
                ]);
            }
            _ => return,
        }
        if ours {
            if v.target().is_some() {
                self.buttons(6, &buttons);
            } else {
                self.text(7, "Choose one of them to copy, open or remove it.", DIM);
            }
            self.here = self.here.start.min(from)..self.lines.len();
        }
    }

    /// What a plugin adds and runs, and what is wrong with it.
    fn plugin(&mut self, p: &Plugin) {
        let v = self.v;
        let place = match &p.link {
            Some(real) => format!("{} → {}", v.short(&p.root), v.short(real)),
            None => v.short(&p.root),
        };
        let id = if p.id.is_empty() {
            String::new()
        } else {
            format!("{} · ", p.id)
        };
        self.text(7, &format!("{id}{place}"), DIM);
        self.adds(7, &p.adds);
        for problem in &p.problems {
            self.text(7, &format!("Problem: {problem}"), "31");
        }
    }

    fn adds(&mut self, from: usize, all: &[Adds]) {
        for a in all {
            self.text(from, &format!("{} {}", word(a.what), a.title), "");
            // The whole command: it is what one says yes to.
            self.text(from + 2, &a.command, "36");
        }
    }

    // ── A plugin that wants in ──────────────────────────────────────────

    fn review(v: &'a View, plugin: &Plugin, from: &str, w: usize) -> Page<'a> {
        let mut p = Page::new(v, w);
        p.text(2, &format!("{} {}", plugin.name, plugin.version), "1");
        if !plugin.about.is_empty() {
            p.text(2, &plugin.about, "");
        }
        let from = super::look::mask_url(from);
        p.text(2, &format!("{} from {from}", plugin.id), DIM);
        p.blank();
        let n = plugin.adds.len();
        let count = match n {
            0 => "It adds nothing.".into(),
            1 => "It would run one command, once it is on:".to_string(),
            n => format!("It would run {n} commands, once it is on:"),
        };
        p.text(2, &count, "1");
        p.adds(4, &plugin.adds);
        p.blank();
        for problem in &plugin.problems {
            p.text(2, &format!("Problem: {problem}"), "31");
        }
        let what = "Nothing of it has run. It is added turned off and runs nothing until you \
            turn it on. Then its commands may do on this computer whatever you may: add only \
            what you trust.";
        p.text(2, what, "33");
        p
    }

    // ── The form ────────────────────────────────────────────────────────

    fn form(v: &'a View, f: &'a Form, w: usize) -> Page<'a> {
        let mut p = Page::new(v, w);
        match f.what {
            What::Bring => {
                p.field(f, Part::Name, "From", &f.name, 1);
                let what = "A folder like ~/code/my-plugin, or a Git address like \
                    https://github.com/me/my-plugin. You see what it contains first.";
                p.text(LABEL + 1, what, DIM);
                return p;
            }
            What::New => {
                p.field(f, Part::Name, "Id", &f.name, 1);
                let what = "Letters, digits, . - _ like me.tools. It gets an example of an \
                    action and of a command that runs when an agent finishes.";
                p.text(LABEL + 1, what, DIM);
                return p;
            }
            What::Server => {}
        }
        p.field(f, Part::Name, "Name", &f.name, 1);
        p.blank();
        p.field(f, Part::Address, "Command", &f.address, 1);
        let what = "What starts it, like npx -y some-server, or its address: https://…";
        p.text(LABEL + 1, what, DIM);
        p.blank();
        let (name, how) = match f.web() {
            true => (
                "Headers",
                "One in each line, Name: value. The values are hidden",
            ),
            false => (
                "Environment",
                "One in each line, NAME=value. The values are hidden",
            ),
        };
        let shown = conceal(f.values.text());
        let mut hidden = Field::default();
        hidden.set(&shown);
        let (a, b) = f
            .values
            .selection()
            .unwrap_or((f.values.caret(), f.values.caret()));
        let start = if f.values.caret() == a { b } else { a };
        hidden.place(across(f.values.text(), &shown, start), false);
        hidden.place(across(f.values.text(), &shown, f.values.caret()), true);
        p.field(f, Part::Values, name, &hidden, 2);
        p.text(LABEL + 1, how, DIM);
        p.blank();
        for (i, a) in v.here().into_iter().enumerate() {
            let tick = if f.agents.contains(&a) { "☑" } else { "☐" };
            let text = format!("{tick} {}", a.name());
            p.button(f, Part::Agent(a), if i == 0 { "For" } else { "" }, &text);
        }
        if v.agents.as_ref().is_some_and(Vec::is_empty) {
            p.text(
                LABEL + 1,
                "None of Claude Code, Codex and OpenCode is installed",
                "31",
            );
        }
        p.blank();
        let scope = f.scope.word();
        let scope = scope[..1].to_uppercase() + &scope[1..];
        p.button(f, Part::Scope, "Where", &format!("‹ {scope} ›"));
        if v.project.is_none() {
            p.text(LABEL + 1, "There is no project here", DIM);
        }
        p.blank();
        p.button(f, Part::Save, "", "Add…");
        p
    }

    fn label(&self, ink: &mut Ink, name: &str, here: bool) {
        ink.put(&format!("  {name}"), if here { "1" } else { DIM }, None);
        ink.to(LABEL, None);
    }

    fn button(&mut self, f: &Form, part: Part, name: &str, text: &str) {
        let here = f.at == part;
        let shade = if here { 0.30 } else { 0.16 };
        let main = part == Part::Save;
        let chip = (!main).then(|| mix(self.v.colors.bg, self.v.colors.fg, shade));
        let mut ink = Ink::new(self.w);
        self.label(&mut ink, name, here);
        let from = ink.col;
        let mark = if here { "▌" } else { " " };
        ink.put(
            &format!("{mark}{text} "),
            if main { "1;30;43" } else { "" },
            chip,
        );
        let hits = vec![(from..ink.col, Hit::Part(part, 0, 0))];
        if here {
            self.here = self.lines.len()..self.lines.len() + 1;
        }
        self.put(ink, None, hits);
    }

    fn field(&mut self, f: &Form, part: Part, name: &str, field: &Field, least: usize) {
        let cols = self.v.cols();
        let here = f.at == part;
        let shade = if here { 0.13 } else { 0.06 };
        let bg = Some(mix(self.v.colors.bg, self.v.colors.fg, shade));
        let rows = prose(field.text(), cols);
        let (caret_row, x) = caret_at(field.text(), &rows, field.caret());
        for i in 0..rows.len().max(least) {
            let mut ink = Ink::new(self.w);
            self.label(&mut ink, if i == 0 { name } else { "" }, here);
            ink.put(" ", "", bg);
            if here && i == caret_row {
                let row = self.lines.len();
                self.caret = Some((ink.col + x, row));
                self.here = row..row + 1;
            }
            if let Some(r) = rows.get(i) {
                put_row(&mut ink, field, r, bg);
            }
            ink.to(LABEL + cols + 2, bg);
            let hits = vec![(0..self.w, Hit::Part(part, i, LABEL + 1))];
            self.put(ink, None, hits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::{Kind, Place, Shown};
    use super::*;
    use crate::tui::plain;

    fn server(name: &str, agent: Agent, scope: Scope, env: &[&str]) -> Server {
        Server {
            name: name.into(),
            agent,
            scope,
            file: PathBuf::from(match agent {
                Agent::Claude => "/home/me/.claude.json",
                Agent::Codex => "/home/me/.codex/config.toml",
                Agent::OpenCode => "/home/me/.config/opencode/opencode.json",
            }),
            line: 7,
            state: State::On,
            shown: Shown {
                kind: Kind::Command,
                address: format!("npx -y {name}-server"),
                env: env.iter().map(|e| e.to_string()).collect(),
                headers: Vec::new(),
                rest: Vec::new(),
                filled_in: false,
            },
        }
    }

    fn plugin(id: &str, on: bool) -> Plugin {
        Plugin {
            folder: id.into(),
            root: format!("/home/me/.config/ringmaster/plugins/{id}").into(),
            link: None,
            id: id.into(),
            name: "Board".into(),
            version: "0.2.0".into(),
            about: "Shows the project's board".into(),
            on,
            adds: vec![
                Adds {
                    what: "pane",
                    title: "Project board".into(),
                    command: "./board --all".into(),
                },
                Adds {
                    what: "hook",
                    title: "agent.done".into(),
                    command: "sh refresh.sh".into(),
                },
            ],
            problems: Vec::new(),
        }
    }

    fn data() -> Data {
        let file = |a, s, f: &str| (a, s, PathBuf::from(f));
        let skill = |name: &str, link: bool| Skill {
            key: format!("/home/me/.agents/skills/{name}").into(),
            name: name.into(),
            about: format!("Use it for {name}"),
            ours: name.starts_with("ringmaster"),
            codex_off: false,
            problem: None,
            places: [false, true][..1 + usize::from(link)]
                .iter()
                .map(|l| Place {
                    dir: match l {
                        false => format!("/home/me/.agents/skills/{name}").into(),
                        true => format!("/home/me/.claude/skills/{name}").into(),
                    },
                    link: *l,
                    project: false,
                    agents: match l {
                        false => vec![Agent::Codex, Agent::OpenCode],
                        true => vec![Agent::Claude, Agent::OpenCode],
                    },
                })
                .collect(),
        };
        let mut web = server("tracker", Agent::Claude, Scope::Project, &[]);
        web.shown.kind = Kind::Http;
        web.shown.address = "https://tracker.example/mcp".into();
        web.shown.headers = vec!["X-Key".into()];
        web.state = State::Asks;
        Data {
            servers: vec![
                server("browser", Agent::Claude, Scope::User, &["API_KEY"]),
                server("browser", Agent::Codex, Scope::User, &["API_KEY"]),
                server("old", Agent::OpenCode, Scope::User, &[]),
                web,
            ],
            skills: vec![skill("draw", true), skill("ringmaster-theme", false)],
            plugins: vec![plugin("me.board", false)],
            bad: Default::default(),
            files: vec![
                file(Agent::Claude, Scope::User, "/home/me/.claude.json"),
                file(Agent::Claude, Scope::Local, "/home/me/.claude.json"),
                file(Agent::Claude, Scope::Project, "/home/me/app/.mcp.json"),
                file(Agent::Codex, Scope::User, "/home/me/.codex/config.toml"),
                file(
                    Agent::OpenCode,
                    Scope::User,
                    "/home/me/.config/opencode/opencode.json",
                ),
                file(
                    Agent::OpenCode,
                    Scope::Project,
                    "/home/me/app/opencode.json",
                ),
            ],
            folders: vec![
                (Agent::Claude, false, "/home/me/.claude/skills".into()),
                (Agent::Claude, true, "/home/me/app/.claude/skills".into()),
            ],
            off_file: "/home/me/.config/ringmaster/plugins-off.toml".into(),
        }
    }

    struct Bench {
        v: View,
        w: usize,
        h: usize,
    }

    impl Bench {
        fn new(tab: Tab) -> Bench {
            let mut b = Bench::empty(tab);
            b.v.set(data());
            b
        }

        fn empty(tab: Tab) -> Bench {
            let mut v = View::new("/home/me".into(), Some(Path::new("/home/me/app")), tab);
            v.set(Data::default());
            v.set_agents(Agent::ALL.into());
            Bench { v, w: 100, h: 34 }
        }

        fn rows(&mut self) -> Vec<String> {
            let (rows, caret) = self.v.draw(self.w, self.h);
            crate::appview::tests::keep(&rows, self.w);
            assert_eq!(rows.len(), self.h);
            assert!(caret.is_none_or(|(x, y)| x <= self.w && y < self.h));
            rows.iter().map(|r| plain(r)).collect()
        }

        fn text(&mut self) -> String {
            self.rows().join("\n")
        }

        fn typed(&mut self, keys: &str) -> &mut Bench {
            for c in keys.chars() {
                self.rows();
                self.v.key(&press(c));
            }
            self
        }

        /// Clicks on a text, the first from the top.
        fn click(&mut self, text: &str) -> &mut Bench {
            let rows = self.rows();
            let at = rows.iter().enumerate().find_map(|(y, r)| {
                let i = r.find(text)?;
                Some((r[..i].chars().count() + 1, y))
            });
            let (x, y) = at.unwrap_or_else(|| panic!("no {text:?} in\n{}", rows.join("\n")));
            // Two clicks at one place in a test aren't a double click.
            self.v.presses = Presses::default();
            self.v.mouse(MouseKind::Press, x, y);
            self
        }

        fn cmds(&mut self) -> Vec<Cmd> {
            std::mem::take(&mut self.v.cmds)
        }

        fn has(&mut self, text: &str) -> &mut Bench {
            let all = self.text();
            assert!(all.contains(text), "no {text:?} in\n{all}");
            self
        }
    }

    #[test]
    fn the_tabs_are_clicked() {
        let mut b = Bench::new(Tab::Mcp);
        b.has("MCP Servers 3").has("Skills 2").has("Plugins 1");
        b.has("npx -y browser-server").has("Claude Code · Codex");
        b.click("Skills 2")
            .has("Use it for draw")
            .has("Ringmaster's own");
        b.click("Plugins 1")
            .has("Shows the project's board")
            .has("off");
        b.typed("1").has("waits for your yes");
        b.typed("\t").has("Use it for draw");
    }

    #[test]
    fn an_empty_tab_says_what_to_do_and_has_a_button() {
        for (tab, title) in [
            (Tab::Mcp, "No MCP servers yet"),
            (Tab::Skills, "No skills yet"),
            (Tab::Plugins, "No plugins yet"),
        ] {
            Bench::empty(tab).has(title);
        }
        let mut b = Bench::empty(Tab::Mcp);
        b.click("Add Server…").has("New MCP server");
        let mut b = Bench::empty(Tab::Plugins);
        b.click("Add From Folder").has("Git address");
    }

    #[test]
    fn a_server_is_copied_checked_and_removed_with_the_mouse() {
        let mut b = Bench::new(Tab::Mcp);
        b.click("browser").has("Choose one of them");
        b.has("Codex, all projects").has("~/.codex/config.toml");
        b.click("Codex, all projects").has("Environment: API_KEY");
        b.click("Check");
        let which = ("browser".to_string(), Agent::Codex, Scope::User);
        assert_eq!(b.cmds(), [Cmd::Check(which.clone())]);
        b.click("Open File");
        assert_eq!(
            b.cmds(),
            [Cmd::Open("/home/me/.codex/config.toml".into(), 7)]
        );
        b.click("Remove…")
            .has("It goes out of ~/.codex/config.toml.");
        b.click("Cancel");
        assert_eq!(b.cmds(), []);
        b.click("Remove…").click("▌ Remove");
        assert_eq!(b.cmds(), [Cmd::RemoveServer(which.clone())]);
        // Only where it isn't and can be.
        b.click("Copy to Another");
        let all = b.text();
        assert!(
            !all.contains("3 Codex") && !all.contains("1 Claude Code, all projects"),
            "{all}"
        );
        b.click("OpenCode, all projects");
        b.has("written to ~/.config/opencode/opencode.json");
        b.has("With the values of API_KEY.");
        b.click("▌ Copy");
        assert_eq!(
            b.cmds(),
            [Cmd::CopyServer(which, Agent::OpenCode, Scope::User)]
        );
        // Codex takes no headers.
        b.typed("\x1b")
            .click("tracker")
            .click("Copy to Another")
            .click("Codex, all projects");
        b.has("Not to Codex: codex mcp add takes no headers (X-Key)");
        b.click("OK");
        // No command takes it away.
        b.typed("\x1b")
            .click("old")
            .has("OpenCode has no command to remove");
        let all = b.text();
        assert!(!all.contains("Remove…") && !all.contains("Check"), "{all}");
        assert_eq!(b.cmds(), []);
    }

    #[test]
    fn a_new_server_hides_its_values_and_names_the_files() {
        let mut b = Bench::new(Tab::Mcp);
        b.click("Add Server…").typed("tools").typed("\n");
        b.v.paste("npx -y tools");
        b.typed("\t");
        b.v.paste("KEY=hush-1\nB=hush 2");
        b.has("KEY=••••••").has("B=••••••");
        assert!(!b.text().contains("hush"));
        // The caret is where the text ends, a click finds its place.
        b.typed("x\x7f");
        b.click("OpenCode");
        b.click("Add…").has("Add “tools” for Claude Code · Codex?");
        b.has("written to ~/.claude.json and ~/.codex/config.toml.");
        b.has("With the values of KEY, B.")
            .has("Codex gets them as arguments");
        assert!(!b.text().contains("hush"));
        b.click("▌ Add");
        let mut cmds = b.cmds();
        assert!(!format!("{cmds:?}").contains("hush"));
        let Some(Cmd::Add(d)) = cmds.pop() else {
            panic!("{cmds:?}")
        };
        assert_eq!(
            (d.values.as_str(), d.agents.len()),
            ("KEY=hush-1\nB=hush 2x\x7f", 2)
        );
        // One of two worked: the form stays for the other.
        let half = vec![
            (Agent::Claude, Ok(())),
            (Agent::Codex, Err("codex: no".into())),
        ];
        b.v.added("tools", half);
        b.has("Added for Claude Code. New sessions have it. codex: no");
        b.typed("\n").has("☐ Claude Code").has("☑ Codex");
        b.v.added("tools", vec![(Agent::Codex, Ok(()))]);
        b.has("Added for Codex").has("MCP Servers");
    }

    #[test]
    fn a_form_says_what_is_missing() {
        let mut b = Bench::new(Tab::Mcp);
        b.click("Add Server…")
            .click("Add…")
            .has("It needs a name")
            .typed("\n");
        b.typed("browser")
            .click("Add…")
            .has("It needs a command")
            .typed("\n");
        b.v.paste("x");
        b.click("Add…")
            .has("has a server “browser” there already")
            .typed("\n");
        // Only this project: not Codex.
        b.click("‹ All projects ›")
            .click("Add…")
            .has("Not for Codex")
            .typed("\n");
        b.typed("\x1b")
            .has("What you wrote is lost")
            .click("▌ Close");
        b.has("npx -y browser-server");
        assert_eq!(b.cmds(), []);
    }

    #[test]
    fn a_skill_is_opened_copied_and_trashed() {
        let mut b = Bench::new(Tab::Skills);
        b.click("draw")
            .click("~/.claude/skills/draw")
            .click("Open  o");
        assert_eq!(
            b.cmds(),
            [Cmd::Open("/home/me/.claude/skills/draw/SKILL.md".into(), 1)]
        );
        b.click("Move to Trash…")
            .has("Only the link ~/.claude/skills/draw goes.");
        b.typed("n")
            .click("~/.agents/skills/draw")
            .click("Move to Trash…");
        b.has("Links to it lead nowhere then: ~/.claude/skills/draw.");
        b.typed("y");
        assert_eq!(
            b.cmds(),
            [Cmd::TrashSkill("/home/me/.agents/skills/draw".into())]
        );
        b.click("Copy to Another")
            .has("Every agent on this computer has it already");
        b.click("ringmaster-theme")
            .click("Move to Trash…")
            .has("comes back")
            .typed("n");
        b.click("Copy to Another")
            .click("Claude Code, this project");
        b.has("goes to ~/app/.claude/skills/ringmaster-theme.");
        b.click("▌ Copy");
        let from = "/home/me/.agents/skills/ringmaster-theme".into();
        let to = "/home/me/app/.claude/skills/ringmaster-theme".into();
        assert_eq!(b.cmds(), [Cmd::CopySkill(from, to)]);
    }

    #[test]
    fn a_plugin_is_turned_on_only_after_its_commands_were_shown() {
        let mut b = Bench::new(Tab::Plugins);
        b.click("Board")
            .has("./board --all")
            .has("On agent.done")
            .has("sh refresh.sh");
        b.click("Turn On…")
            .has("It may run 2 commands")
            .has("Pane Project board: ./board --all");
        b.has("~/.config/ringmaster/plugins-off.toml");
        assert_eq!(b.cmds(), []);
        b.click("▌ Turn On");
        assert_eq!(b.cmds(), [Cmd::Turn("me.board".into(), true)]);
        b.click("Open Folder")
            .click("Remove…")
            .has("goes to the Trash")
            .typed("y");
        let root = "/home/me/.config/ringmaster/plugins/me.board".into();
        assert_eq!(
            b.cmds(),
            [Cmd::Folder(root), Cmd::RemovePlugin("me.board".into())]
        );
        b.click("New Plugin…")
            .typed("a b")
            .click("Make It…")
            .has("An id has")
            .typed("\n");
        b.typed("\x7f").v.form = None;
        b.click("New Plugin…")
            .typed("me.x\n")
            .has("plugins/me.x.")
            .typed("y");
        assert_eq!(b.cmds(), [Cmd::NewPlugin("me.x".into())]);
    }

    #[test]
    fn a_plugin_that_wants_in_shows_what_it_runs() {
        let mut b = Bench::new(Tab::Plugins);
        b.typed("a").typed("https://h.io/x\n");
        assert_eq!(b.cmds(), [Cmd::Bring("https://h.io/x".into())]);
        b.v.review(plugin("me.new", false), "https://me:hush@h.io/x".into());
        b.has("It would run 2 commands")
            .has("./board --all")
            .has("Nothing of it has run");
        assert!(!b.text().contains("hush"));
        b.click("Don't Add");
        assert_eq!(b.cmds(), [Cmd::Take(false)]);
        b.v.review(plugin("me.new", false), "~/x".into());
        b.click("Add, Turned Off");
        assert_eq!(b.cmds(), [Cmd::Take(true)]);
        // It is there only with the next look at the folder.
        b.v.set(Data::default());
        b.v.plugin_added("me.board");
        b.has("Added, off");
        b.v.set(data());
        b.has("./board --all").has("Turn On…");
    }

    #[test]
    fn a_broken_file_is_named() {
        let mut b = Bench::empty(Tab::Mcp);
        let mut d = data();
        d.bad[0].push(Problem {
            file: "/home/me/.claude.json".into(),
            text: "not valid JSON at line 3".into(),
        });
        b.v.set(d);
        b.has("~/.claude.json: not valid JSON at line 3")
            .has("changes nothing");
    }

    #[test]
    fn the_filter_finds_by_name() {
        let mut b = Bench::new(Tab::Mcp);
        b.click("Filter").typed("track").has("tracker");
        assert!(!b.text().contains("browser"));
        b.typed("zz")
            .has("Nothing with “trackzz”")
            .typed("\n")
            .click("Show All");
        b.has("browser");
    }

    #[test]
    fn hidden_values_keep_their_places() {
        assert_eq!(conceal("A=b\u{e4}\nX-K: v\nplain"), "A=••\nX-K:••\nplain");
        let (a, b) = ("A=\u{e4}b", "A=••");
        assert_eq!(across(b, a, b.len()), a.len());
        assert_eq!(across(a, b, 4), 5);
    }

    #[test]
    fn any_keys_and_clicks_in_any_size_are_fine() {
        let mut n: u64 = 7;
        let mut next = |most: usize| {
            n = n
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (n >> 33) as usize % most
        };
        let keys: Vec<char> = "123jknacpoedyr/ ?\n\t\x1b←→xq=".chars().collect();
        for tab in Tab::ALL {
            let mut b = Bench::new(tab);
            for i in 0..1500 {
                if i % 40 == 0 {
                    (b.w, b.h) = (1 + next(130), 1 + next(40));
                }
                let (rows, _) = b.v.draw(b.w, b.h);
                for r in &rows {
                    assert!(cells(&plain(r)) <= b.w, "{}: {:?}", b.w, plain(r));
                }
                match next(4) {
                    0 => b.v.mouse(MouseKind::Press, next(130), next(40)),
                    1 => b.v.mouse(MouseKind::WheelDown, next(130), next(40)),
                    _ => b.v.key(&press(keys[next(keys.len())])),
                }
                if next(90) == 0 {
                    b.v.review(plugin("me.new", false), "~/x".into());
                }
            }
        }
    }
}
