//! The sidebar (like Herdr's): spaces, agents with their status across
//! every window, and core terminals no window shows. This file builds the
//! rows from plain data; `chrome.rs` draws them and main.rs runs clicks.

/// What a click on a row (or a row's button) does.
#[derive(Clone, Debug, PartialEq)]
pub enum Click<W, P> {
    /// Show this place (a window's tab) and bring its window to front.
    Window(W),
    /// Focus this pane in its window.
    Pane(W, P),
    /// Look at a core terminal no window shows (peek over the tab).
    Terminal(String),
    /// Open a core terminal no window shows (an agent) as a tab in the
    /// space of its folder.
    Open(String),
    /// A new space in the current window.
    NewSpace,
    /// The list of archived spaces (the Spaces heading's Archived button).
    Archived,
    /// A folder (a worktree checkout) as a space: shown if a space is
    /// already there, else opened.
    Folder(String),
    /// Continue a saved session: `claude --resume ID`, in this folder.
    Chat(String, String),
    /// New work from this issue, pull request or branch (`issue/12`).
    From(String),
    /// Whatever has an action of its own.
    Act(crate::engine::action::Action),
    /// A page, in the browser.
    Link(String),
    Member(crate::workspace::SpaceId, std::path::PathBuf),
    /// A space on this SSH machine: shown if there is one, else opened.
    Machine(String),
    /// Add an SSH machine.
    AddMachine,
    /// Stop a background terminal (its program ends, it is removed).
    StopTerminal(String),
    /// Stop every background terminal.
    StopBackground,
    /// Start an agent (the "+" menu's agents).
    NewAgent,
    AgentActivity,
    /// Close a space (its terminals end): the × on its row.
    CloseSpace(W),
    /// Fold or unfold a space's terminals (its chevron).
    ToggleSpace(W),
    /// A new terminal in this space (the + on its row).
    NewTabIn(W),
    /// Close this tab (the × on a terminal row).
    CloseTab(W),
    /// Fold or unfold a split tab's panes.
    ToggleTab(W),
    /// Close this pane of a split tab (the × on its row).
    ClosePane(W, P),
    /// Fold or unfold the Tools (their heading).
    ToggleTools,
}

/// What dragging a row moves: rows reorder within their list.
#[derive(Clone, Debug, PartialEq)]
pub enum Drag<W> {
    /// A space (the tab its row shows).
    Space(W),
    /// An agent, by its pin key.
    Agent(String),
    /// An SSH machine.
    Machine(String),
    /// A terminal (tab) listed under its space: dragged like a tab.
    Tab(W),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Dim,
    /// The current space or tab.
    Current,
    /// Needs you (blocked, error).
    Alert,
    Working,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A section title (SPACES, AGENTS, BACKGROUND).
    Heading,
    Space,
    /// A tab listed under its space.
    Tab,
    /// A pane of a split tab, listed under the tab.
    Pane,
    /// An agent card: two lines (app and state, then where it is).
    Agent,
    Background,
    /// One of Ringmaster's screens, under Tools.
    Tool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row<W, P> {
    pub kind: Kind,
    pub mark: String,
    pub text: String,
    /// Shown dimmer: a space's branch, an agent's place, a heading's count.
    pub detail: String,
    /// An agent's state word (shown as a colored pill).
    pub state: String,
    pub tone: Tone,
    pub indent: usize,
    pub click: Option<Click<W, P>>,
    /// A small button at the row's right end (a heading's "+").
    pub button: Option<(String, Click<W, P>)>,
    /// The name its logo is found by (an agent's app), when not `text`.
    pub icon: String,
    /// Dragging it moves this.
    pub drag: Option<Drag<W>>,
    /// An agent or a space kept at the top.
    pub pinned: bool,
    /// A space's chevron: unfolded or not, and what clicking it does.
    pub fold: Option<(bool, Click<W, P>)>,
    /// A "+" shown under the mouse before the row's button.
    pub add: Option<Click<W, P>>,
    /// A heading's text button left of its "+" (Spaces: Archived).
    pub extra: Option<(String, Click<W, P>)>,
    /// A space that was put to sleep.
    pub asleep: bool,
    /// Its SF Symbol, when it isn't the one of its kind.
    pub symbol: Option<&'static str>,
}

impl<W, P> Row<W, P> {
    fn new(kind: Kind, text: impl Into<String>) -> Row<W, P> {
        Row {
            kind,
            mark: String::new(),
            text: text.into(),
            detail: String::new(),
            state: String::new(),
            tone: Tone::Normal,
            indent: 0,
            click: None,
            button: None,
            icon: String::new(),
            drag: None,
            pinned: false,
            fold: None,
            add: None,
            extra: None,
            asleep: false,
            symbol: None,
        }
    }
}

/// Puts the Archived button on the Spaces heading while any space is
/// archived (`archived` = how many).
pub fn show_archived<W, P>(rows: &mut [Row<W, P>], archived: usize) {
    if archived == 0 {
        return;
    }
    if let Some(head) = rows
        .iter_mut()
        .find(|r| r.kind == Kind::Heading && r.text == "Spaces")
    {
        head.extra = Some(("Archived".into(), Click::Archived));
    }
}

/// The Tools section: Ringmaster's screens, picked by `sidebar_tools`, each
/// with its key (`keys`). Nothing when none is picked.
pub fn tools<W, P>(
    setting: &str,
    folded: bool,
    keys: &dyn Fn(&crate::engine::action::Action) -> String,
) -> Vec<Row<W, P>> {
    let shown = crate::tools::shown(setting);
    if shown.is_empty() {
        return Vec::new();
    }
    let mut head = Row::new(Kind::Heading, "Tools");
    head.click = Some(Click::ToggleTools);
    head.fold = Some((!folded, Click::ToggleTools));
    let mut rows = vec![head];
    for tool in shown.into_iter().filter(|_| !folded) {
        let action = tool.action();
        let mut row = Row::new(Kind::Tool, tool.title);
        row.detail = keys(&action);
        row.symbol = Some(tool.symbol);
        row.click = Some(Click::Act(action));
        rows.push(row);
    }
    rows
}

/// Where the rows are, from the first one's top: (top, height) of each, for
/// text lines `ch` high. The second value is the height of all.
pub fn places<W, P>(rows: &[Row<W, P>], ch: usize) -> (Vec<(usize, usize)>, usize) {
    let mut y = 0;
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let h = match row.kind {
            Kind::Agent => ch * 2 + ch / 2,
            _ => ch + ch / 2,
        };
        if row.kind == Kind::Heading && i > 0 {
            y += ch / 2;
        }
        out.push((y, h));
        y += h;
    }
    (out, y)
}

/// How far the rows are scrolled up, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    pub top: f64,
    /// The farthest they go (0: all of them fit).
    pub most: usize,
    /// The row to bring into view with the next picture.
    pub to: Option<usize>,
}

impl Scroll {
    /// The wheel went `by` pixels down. False: nothing moves.
    pub fn roll(&mut self, by: f64) -> bool {
        let was = self.top;
        self.top = (was + by).clamp(0.0, self.most as f64);
        self.top != was
    }

    /// Rows `total` high in a view `page` high: never past their end, and
    /// the row at `to` (its top and height) in view.
    pub fn fit(&mut self, total: usize, page: usize, to: Option<(usize, usize)>) {
        self.most = total.saturating_sub(page);
        if let Some((y, h)) = to {
            let least = (y + h).saturating_sub(page) as f64;
            self.top = self.top.max(least).min(y as f64);
        }
        self.top = self.top.clamp(0.0, self.most as f64);
        self.to = None;
    }
}

/// How long after a click in the sidebar what came of it doesn't move the
/// rows: the next one would be under the mouse.
const CLICKED: std::time::Duration = std::time::Duration::from_secs(2);

impl Scroll {
    /// Another row is in front now. `clicked`: how long ago the mouse
    /// clicked in the sidebar.
    pub fn show(&mut self, row: Option<usize>, clicked: Option<std::time::Duration>) {
        if clicked.is_none_or(|t| t > CLICKED) {
            self.to = row;
        }
    }
}

/// The row of what is in front: the current space, terminal or pane.
pub fn current<W, P>(rows: &[Row<W, P>]) -> Option<usize> {
    rows.iter().position(|r| r.tone == Tone::Current)
}

/// Values a row can show, by token name (`name`, `branch`, `$label`...).
pub type Fields = Vec<(String, String)>;

/// Which values a sidebar row shows (`sidebar_space_row`,
/// `sidebar_agent_row` in config.toml): tokens before `|` make its text,
/// those after it the dimmer detail. Values are joined with " · "; a
/// token without a value is left out with its separator.
#[derive(Clone, Debug, PartialEq)]
pub struct RowLayout {
    pub main: Vec<String>,
    pub detail: Vec<String>,
}

pub const SPACE_ROW: &str = "name | branch sync machine ports muted asleep";
pub const AGENT_ROW: &str = "agent | place";

impl RowLayout {
    /// Tokens are separated by spaces or commas.
    pub fn parse(text: &str) -> RowLayout {
        let words = |part: &str| -> Vec<String> {
            part.split(|c: char| c.is_whitespace() || c == ',')
                .filter(|w| !w.is_empty())
                .map(String::from)
                .collect()
        };
        let (main, detail) = text.split_once('|').unwrap_or((text, ""));
        RowLayout {
            main: words(main),
            detail: words(detail),
        }
    }

    /// Whether the row shows `token`.
    pub fn uses(&self, token: &str) -> bool {
        self.main.iter().chain(&self.detail).any(|t| t == token)
    }

    fn render(tokens: &[String], fields: &Fields) -> String {
        tokens
            .iter()
            .filter_map(|t| {
                fields
                    .iter()
                    .find(|(k, _)| k == t)
                    .map(|(_, v)| v.trim())
                    .filter(|v| !v.is_empty())
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// The row layouts of the two kinds of rows that have them.
#[derive(Clone, Debug, PartialEq)]
pub struct Layouts {
    pub space: RowLayout,
    pub agent: RowLayout,
}

impl Default for Layouts {
    fn default() -> Layouts {
        Layouts {
            space: RowLayout::parse(SPACE_ROW),
            agent: RowLayout::parse(AGENT_ROW),
        }
    }
}

/// One pane of a split tab.
pub struct PaneInfo<P> {
    pub id: P,
    pub title: String,
    pub icon: String,
    pub detail: String,
    pub mark: Option<&'static str>,
    pub focused: bool,
}

/// One tab of a space.
pub struct TabInfo<W, P = ()> {
    pub window: W,
    pub title: String,
    pub current: bool,
    /// The tab's most urgent agent mark, if any.
    pub mark: Option<&'static str>,
    /// What its logo is found by: the agent's app or the program in front.
    pub icon: String,
    /// Dim text at the right: its agent's state.
    pub detail: String,
    /// Its panes when it is split (two or more share its screen).
    pub panes: Vec<PaneInfo<P>>,
    /// A split tab's panes are listed (not folded away).
    pub expanded: bool,
}

pub struct SpaceInfo<W, P = ()> {
    pub name: String,
    /// More values for its row layout: branch, machine, folder...
    pub fields: Fields,
    /// Where a click goes (the tab the space shows).
    pub at: W,
    /// The space being looked at.
    pub current: bool,
    /// The most urgent agent mark among all its tabs.
    pub mark: Option<&'static str>,
    /// Its terminals (tabs), listed under it while unfolded.
    pub tabs: Vec<TabInfo<W, P>>,
    /// Unfolded: its terminals are listed.
    pub expanded: bool,
    /// Grouped under the space above (a worktree).
    pub child: bool,
}

/// An agent: a pane (or core terminal) whose program reports status.
pub struct AgentInfo<W, P> {
    pub state: String,
    pub app: String,
    pub place: String,
    pub progress: Option<u8>,
    pub at: Click<W, P>,
    /// More values for its row layout: space, tab, folder, `$label`...
    pub fields: Fields,
    /// What pins it: its core terminal id (`t5`), else `p<pane>`.
    pub key: String,
    /// Its place among the pinned agents.
    pub pinned: Option<usize>,
    /// The agent that started it (`ring agent start`): its `key`. Listed
    /// under that agent, one step in.
    pub parent: Option<String>,
}

/// A configured SSH machine.
pub struct MachineInfo {
    pub target: String,
    /// A space of this window is on it.
    pub open: bool,
}

pub struct BackgroundInfo {
    pub id: String,
    pub label: String,
    pub place: String,
}

pub fn mark_for(state: &str) -> (&'static str, Tone) {
    match state {
        "blocked" => ("●", Tone::Alert),
        "error" => ("✕", Tone::Alert),
        "done" => ("✓", Tone::Done),
        "working" => ("◌", Tone::Working),
        "paused" => ("‖", Tone::Dim),
        _ => ("·", Tone::Dim),
    }
}

/// Words for a state, as the user reads them.
pub fn state_words(state: &str) -> &str {
    match state {
        "blocked" => "needs you",
        "error" => "error",
        "done" => "done",
        "working" => "working",
        other => other,
    }
}

pub fn build<W: Clone, P: Clone + PartialEq>(
    spaces: &[SpaceInfo<W, P>],
    agents: &[AgentInfo<W, P>],
    background: &[BackgroundInfo],
    machines: &[MachineInfo],
    layouts: &Layouts,
) -> Vec<Row<W, P>> {
    let mut rows = Vec::new();

    let mut head = Row::new(Kind::Heading, "Spaces");
    head.button = Some(("+".into(), Click::NewSpace));
    rows.push(head);
    for space in spaces {
        let mut fields = space.fields.clone();
        fields.push(("name".into(), space.name.clone()));
        let text = RowLayout::render(&layouts.space.main, &fields);
        let text = if text.is_empty() {
            space.name.clone()
        } else {
            text
        };
        let mut row = Row::new(Kind::Space, text);
        (row.mark, row.tone) = match (space.mark, space.current) {
            (Some(m), _) => (m.to_string(), mark_tone(m)),
            (None, true) => (String::new(), Tone::Current),
            (None, false) => (String::new(), Tone::Normal),
        };
        if space.current {
            row.tone = Tone::Current;
        }
        row.detail = RowLayout::render(&layouts.space.detail, &fields);
        let says = |key: &str| space.fields.iter().any(|(k, _)| k == key);
        (row.asleep, row.pinned) = (says("asleep"), says("pinned"));
        row.indent = usize::from(space.child);
        row.click = Some(Click::Window(space.at.clone()));
        row.drag = Some(Drag::Space(space.at.clone()));
        row.button = Some(("×".into(), Click::CloseSpace(space.at.clone())));
        row.add = Some(Click::NewTabIn(space.at.clone()));
        // A folder with its terminals inside: the row is the folder, the
        // terminals are rows under it (folded away with the chevron).
        if !space.tabs.is_empty() {
            row.fold = Some((space.expanded, Click::ToggleSpace(space.at.clone())));
            // Unfolded, the current terminal is marked, not the folder.
            if space.expanded && row.tone == Tone::Current {
                row.tone = space.mark.map_or(Tone::Normal, mark_tone);
            }
        }
        rows.push(row);
        if !space.expanded {
            continue;
        }
        for tab in &space.tabs {
            let mut row = Row::new(Kind::Tab, tab.title.clone());
            (row.mark, row.tone) = match tab.mark {
                Some(m) => (m.to_string(), mark_tone(m)),
                None => (String::new(), Tone::Normal),
            };
            if tab.current {
                row.tone = Tone::Current;
            }
            row.icon = tab.icon.clone();
            row.symbol = crate::tools::symbol(&tab.icon);
            row.detail = tab.detail.clone();
            row.indent = 1 + usize::from(space.child);
            row.click = Some(Click::Window(tab.window.clone()));
            row.button = Some(("×".into(), Click::CloseTab(tab.window.clone())));
            row.drag = Some(Drag::Tab(tab.window.clone()));
            // A split: its panes are listed under it, one step further in
            // (folded away with its chevron, like a space).
            if tab.panes.len() > 1 {
                row.fold = Some((tab.expanded, Click::ToggleTab(tab.window.clone())));
                if row.detail.is_empty() {
                    row.detail = format!("{} panes", tab.panes.len());
                }
                // Unfolded, the focused pane's row is the current one.
                if tab.current && tab.expanded {
                    row.tone = tab.mark.map_or(Tone::Normal, mark_tone);
                }
                let indent = row.indent + 1;
                rows.push(row);
                if !tab.expanded {
                    continue;
                }
                for pane in &tab.panes {
                    let mut row = Row::new(Kind::Pane, pane.title.clone());
                    (row.mark, row.tone) = match pane.mark {
                        Some(m) => (m.to_string(), mark_tone(m)),
                        None => (String::new(), Tone::Normal),
                    };
                    if tab.current && pane.focused {
                        row.tone = Tone::Current;
                    }
                    row.icon = pane.icon.clone();
                    row.symbol = crate::tools::symbol(&pane.icon);
                    row.detail = pane.detail.clone();
                    row.indent = indent;
                    row.click = Some(Click::Pane(tab.window.clone(), pane.id.clone()));
                    row.button = Some((
                        "×".into(),
                        Click::ClosePane(tab.window.clone(), pane.id.clone()),
                    ));
                    rows.push(row);
                }
                continue;
            }
            rows.push(row);
        }
    }

    {
        let mut head = Row::new(Kind::Heading, "Agents");
        head.button = Some(("+".into(), Click::NewAgent));
        head.click = Some(Click::AgentActivity);
        let need = agents
            .iter()
            .filter(|a| matches!(a.state.as_str(), "blocked" | "error"))
            .count();
        if need > 0 {
            head.detail = format!("{need} need you");
            head.tone = Tone::Alert;
        }
        rows.push(head);
        if agents.is_empty() {
            let mut row = Row::new(Kind::Tab, "none running");
            row.mark = " ".into();
            row.tone = Tone::Dim;
            rows.push(row);
        }
        // Pinned ones first (in their order), then the most urgent;
        // stable otherwise.
        let mut order: Vec<&AgentInfo<W, P>> = agents.iter().collect();
        order.sort_by_key(|a| {
            (
                a.pinned.is_none(),
                a.pinned.unwrap_or(0),
                std::cmp::Reverse(urgency(&a.state)),
            )
        });
        // Helpers go right under the agent that started them (a tree);
        // one whose parent isn't listed stands on its own.
        let keys: Vec<&str> = order.iter().map(|a| a.key.as_str()).collect();
        let is_top = |a: &AgentInfo<W, P>| a.parent.as_deref().is_none_or(|p| !keys.contains(&p));
        let mut tree: Vec<(&AgentInfo<W, P>, usize)> = Vec::new();
        let mut stack: Vec<(&AgentInfo<W, P>, usize)> = order
            .iter()
            .rev()
            .filter(|a| is_top(a))
            .map(|a| (*a, 0))
            .collect();
        while let Some((a, depth)) = stack.pop() {
            if tree.iter().any(|(t, _)| t.key == a.key) {
                continue; // A loop of parents: listed once.
            }
            tree.push((a, depth));
            for child in order
                .iter()
                .rev()
                .filter(|c| c.parent.as_deref() == Some(a.key.as_str()))
            {
                stack.push((child, depth + 1));
            }
        }
        for (a, depth) in tree {
            let (mark, tone) = mark_for(&a.state);
            let app = if a.app.is_empty() { "agent" } else { &a.app };
            let state = match a.progress {
                Some(p) => format!("{} {p}%", state_words(&a.state)),
                None => state_words(&a.state).to_string(),
            };
            let mut fields = a.fields.clone();
            fields.push(("agent".into(), app.to_string()));
            fields.push(("state".into(), state.clone()));
            fields.push(("place".into(), a.place.clone()));
            let text = RowLayout::render(&layouts.agent.main, &fields);
            let mut row = Row::new(Kind::Agent, if text.is_empty() { app.into() } else { text });
            row.icon = app.to_string();
            row.mark = mark.to_string();
            row.tone = tone;
            row.state = state;
            row.detail = RowLayout::render(&layouts.agent.detail, &fields);
            row.click = Some(a.at.clone());
            row.drag = Some(Drag::Agent(a.key.clone()));
            row.pinned = a.pinned.is_some();
            row.indent = depth.min(3);
            rows.push(row);
        }
    }

    let mut head = Row::new(Kind::Heading, "Machines");
    head.button = Some(("+".into(), Click::AddMachine));
    rows.push(head);
    for m in machines {
        let mut row = Row::new(Kind::Space, crate::machines::label(&m.target));
        row.mark = "⇄".to_string();
        row.tone = if m.open { Tone::Normal } else { Tone::Dim };
        if m.target.contains('@') {
            row.detail = m.target.split('@').next().unwrap_or("").to_string();
        }
        row.click = Some(Click::Machine(m.target.clone()));
        row.drag = Some(Drag::Machine(m.target.clone()));
        rows.push(row);
    }

    if !background.is_empty() {
        let mut head = Row::new(Kind::Heading, "Background");
        head.button = Some(("Stop All".into(), Click::StopBackground));
        rows.push(head);
        for b in background {
            let mut row = Row::new(Kind::Background, format!("{} {}", b.id, b.label));
            row.mark = "▸".to_string();
            row.detail = b.place.clone();
            row.click = Some(Click::Terminal(b.id.clone()));
            row.button = Some(("×".into(), Click::StopTerminal(b.id.clone())));
            rows.push(row);
        }
    }
    rows
}

pub fn mark_tone(mark: &str) -> Tone {
    match mark {
        "●" | "✕" => Tone::Alert,
        "✓" => Tone::Done,
        "◌" => Tone::Working,
        "‖" => Tone::Dim,
        _ => Tone::Normal,
    }
}

pub fn urgency(state: &str) -> u8 {
    match state {
        "blocked" => 4,
        "error" => 3,
        "done" => 2,
        "working" | "paused" => 1,
        _ => 0,
    }
}

/// Last folder name of a path, `~` for home.
pub fn short_place(path: &str) -> String {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
    if home.as_deref() == Some(path.trim_end_matches('/')) {
        return "~".into();
    }
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// `git_branch` remembered for 2 s: the sidebar asks for every space on
/// every frame, and opening files 60 times a second for it showed up in
/// profiles.
pub fn git_branch_cached(dir: &std::path::Path) -> Option<String> {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    type Cache = HashMap<std::path::PathBuf, (Instant, Option<String>)>;
    thread_local! {
        static CACHE: RefCell<Cache> = RefCell::new(HashMap::new());
    }
    let now = Instant::now();
    if let Some(b) = CACHE.with(|c| {
        c.borrow()
            .get(dir)
            .filter(|(at, _)| now.duration_since(*at) < Duration::from_secs(2))
            .map(|(_, b)| b.clone())
    }) {
        return b;
    }
    let b = git_branch(dir);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 256 {
            c.clear();
        }
        c.insert(dir.to_path_buf(), (now, b.clone()));
    });
    b
}

/// "↑ahead ↓behind" from `git rev-list --left-right --count @{u}...HEAD`
/// output ("behind<TAB>ahead"); None when in step or unreadable.
pub fn sync_label(counts: &str) -> Option<String> {
    let mut n = counts.split_whitespace().map(|w| w.parse::<u32>().ok());
    let (behind, ahead) = (n.next()??, n.next()??);
    let mut parts = Vec::new();
    if ahead > 0 {
        parts.push(format!("↑{ahead}"));
    }
    if behind > 0 {
        parts.push(format!("↓{behind}"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// How far `dir`'s branch is ahead of / behind its upstream, as last
/// counted. Counting runs git on a thread, at most every 30 s per folder
/// and never fetches, so the first call (and a stale one) returns what is
/// known so far.
pub fn git_sync_cached(dir: &std::path::Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};
    /// (counted at, label, a count running)
    type Cache = HashMap<std::path::PathBuf, (Option<Instant>, Option<String>, bool)>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    let mut cache = CACHE.lock().ok()?;
    if cache.len() > 256 {
        cache.retain(|_, e| e.2);
    }
    let entry = cache
        .entry(dir.to_path_buf())
        .or_insert((None, None, false));
    let stale = entry
        .0
        .is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
    if stale && !entry.2 {
        entry.2 = true;
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            // A hung git (a network folder) is stopped, so the folder is
            // counted again later instead of never.
            let child = std::process::Command::new("git")
                .arg("--no-optional-locks")
                .arg("-C")
                .arg(&dir)
                .args(["rev-list", "--left-right", "--count", "@{upstream}...HEAD"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn();
            let label = child.ok().and_then(|mut child| {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) if status.success() => break,
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(20))
                        }
                        _ => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return None;
                        }
                    }
                }
                let mut text = String::new();
                use std::io::Read;
                child.stdout.take()?.read_to_string(&mut text).ok()?;
                sync_label(&text)
            });
            if let Ok(mut cache) = CACHE.lock() {
                cache.insert(dir, (Some(Instant::now()), label, false));
            }
        });
    }
    entry.1.clone()
}

/// Git's folder of the checkout `top`: `.git`, or where a worktree's
/// `.git` file says.
pub fn git_dir(top: &std::path::Path) -> Option<std::path::PathBuf> {
    let git = top.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let text = std::fs::read_to_string(&git).ok()?;
    Some(top.join(text.strip_prefix("gitdir:")?.trim()))
}

/// The git branch checked out in `dir` or a parent (reads `.git/HEAD`,
/// following a worktree's `.git` file). None outside a repo; a short
/// commit id when detached. For the folder of a task that of its first
/// repository: they are made on one branch.
pub fn git_branch(dir: &std::path::Path) -> Option<String> {
    if let Some(task) = crate::taskfolder::read(dir) {
        let there = task.repos.iter().map(|r| dir.join(r));
        return there.filter(|r| r.is_dir()).find_map(|r| git_branch(&r));
    }
    let mut d = Some(dir);
    while let Some(here) = d {
        let head = git_dir(here).and_then(|g| std::fs::read_to_string(g.join("HEAD")).ok());
        if let Some(head) = head {
            let head = head.trim();
            return Some(match head.strip_prefix("ref: refs/heads/") {
                Some(branch) => branch.to_string(),
                None => head.chars().take(7).collect(),
            });
        }
        d = here.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_rows(setting: &str, folded: bool) -> Vec<Row<u8, u8>> {
        tools(setting, folded, &|a| match a {
            crate::engine::action::Action::Resources(_) => "⌥⌘E".into(),
            _ => String::new(),
        })
    }

    #[test]
    fn tools_are_rows_with_their_keys_and_fold() {
        use crate::engine::action::Action;
        let rows = tool_rows("resources schedules", false);
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].kind, &rows[0].text[..]), (Kind::Heading, "Tools"));
        assert_eq!(rows[0].fold, Some((true, Click::ToggleTools)));
        assert_eq!(rows[0].click, Some(Click::ToggleTools));
        assert_eq!((rows[1].kind, &rows[1].text[..]), (Kind::Tool, "Resources"));
        assert_eq!(rows[1].detail, "⌥⌘E");
        assert_eq!(rows[1].click, Some(Click::Act(Action::Resources(false))));
        assert_eq!(rows[2].click, Some(Click::Act(Action::Schedules)));
        assert!(rows[2].symbol.is_some() && rows[2].detail.is_empty());
        let folded = tool_rows("resources schedules", true);
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].fold, Some((false, Click::ToggleTools)));
        assert!(tool_rows("", false).is_empty());
        assert!(tool_rows("kitchen", false).is_empty());
    }

    #[test]
    fn rows_lie_one_under_the_other() {
        let mut rows = tool_rows("resources", false);
        rows.push(Row::new(Kind::Heading, "Agents"));
        rows.push(Row::new(Kind::Agent, "claude"));
        let (at, total) = super::places(&rows, 20);
        assert_eq!(at, [(0, 30), (30, 30), (70, 30), (100, 50)]);
        assert_eq!(total, 150);
    }

    #[test]
    fn a_click_leaves_the_rows_where_they_are() {
        let ms = std::time::Duration::from_millis;
        let mut s = Scroll::default();
        // It opened a tab, whose row is out of sight.
        s.show(Some(9), Some(ms(300)));
        assert_eq!(s.to, None);
        // By key, also long after a click.
        s.show(Some(9), Some(ms(5000)));
        assert_eq!(s.to, Some(9));
        s.show(Some(4), None);
        assert_eq!(s.to, Some(4));
    }

    #[test]
    fn scrolling_stays_within_the_rows() {
        let mut s = Scroll::default();
        s.fit(500, 200, None);
        assert_eq!((s.top, s.most), (0.0, 300));
        assert!(!s.roll(-10.0), "at the top");
        assert!(s.roll(120.5) && s.roll(900.0));
        assert_eq!(s.top, 300.0);
        // Rows went away.
        s.fit(260, 200, None);
        assert_eq!(s.top, 60.0);
        s.fit(100, 200, None);
        assert_eq!((s.top, s.most), (0.0, 0));
        assert!(!s.roll(5.0), "everything fits");
    }

    #[test]
    fn a_row_comes_into_view_and_no_farther() {
        let mut s = Scroll::default();
        s.fit(500, 200, Some((300, 30)));
        assert_eq!(s.top, 130.0, "at the lower edge");
        s.fit(500, 200, Some((200, 30)));
        assert_eq!(s.top, 130.0, "in view already");
        s.fit(500, 200, Some((40, 30)));
        assert_eq!(s.top, 40.0, "at the upper edge");
        s.fit(500, 20, Some((40, 30)));
        assert_eq!(s.top, 40.0, "taller than the view: its top");
    }

    #[test]
    fn a_tab_with_a_screen_of_ringmaster_has_its_symbol() {
        let tab = |icon: &str| TabInfo::<u32, u64> {
            window: 1,
            title: "x".into(),
            current: false,
            mark: None,
            icon: icon.into(),
            detail: String::new(),
            panes: Vec::new(),
            expanded: true,
        };
        let spaces = [SpaceInfo {
            name: "ring".into(),
            fields: Vec::new(),
            at: 1,
            current: false,
            mark: None,
            tabs: vec![tab("ring schedules"), tab("zsh")],
            expanded: true,
            child: false,
        }];
        let rows = build(&spaces, &[], &[], &[], &Layouts::default());
        let symbols: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == Kind::Tab && r.text == "x")
            .map(|r| r.symbol)
            .collect();
        assert_eq!(symbols, [Some("calendar.badge.clock"), None]);
    }

    #[test]
    fn a_folded_space_hides_its_terminals() {
        let tab = |w: u32| TabInfo::<u32, u64> {
            window: w,
            title: format!("t{w}"),
            current: w == 1,
            mark: None,
            icon: String::new(),
            detail: String::new(),
            panes: Vec::new(),
            expanded: true,
        };
        let space = |at: u32, expanded: bool, tabs: Vec<TabInfo<u32, u64>>| SpaceInfo {
            name: format!("s{at}"),
            fields: Vec::new(),
            at,
            current: at == 1,
            mark: None,
            tabs,
            expanded,
            child: false,
        };
        let spaces = vec![
            space(1, false, vec![tab(1), tab(2)]),
            space(3, true, vec![tab(3)]),
            // No terminals: no chevron, a click opens one.
            space(4, true, Vec::new()),
        ];
        let rows: Vec<Row<u32, u64>> = build(&spaces, &[], &[], &[], &Layouts::default());
        let names: Vec<&str> = rows.iter().take(5).map(|r| r.text.as_str()).collect();
        assert_eq!(names, ["Spaces", "s1", "s3", "t3", "s4"]);
        // Folded and current: the folder row itself is marked.
        assert_eq!(rows[1].tone, Tone::Current);
        assert_eq!(rows[1].fold, Some((false, Click::ToggleSpace(1))));
        assert_eq!(rows[3].indent, 1);
        assert_eq!(rows[4].fold, None);
    }

    #[test]
    fn a_split_tab_lists_its_panes_under_it() {
        let pane = |id: u64, focused: bool| PaneInfo {
            id,
            title: format!("p{id}"),
            icon: String::new(),
            detail: String::new(),
            mark: None,
            focused,
        };
        let spaces = |expanded: bool| {
            vec![SpaceInfo {
                name: "s".into(),
                fields: Vec::new(),
                at: 1u32,
                current: true,
                mark: None,
                tabs: vec![TabInfo {
                    window: 1,
                    title: "t".into(),
                    current: true,
                    mark: None,
                    icon: String::new(),
                    detail: String::new(),
                    panes: vec![pane(5, false), pane(6, true)],
                    expanded,
                }],
                expanded: true,
                child: false,
            }]
        };
        let rows = build(&spaces(true), &[], &[], &[], &Layouts::default());
        let names: Vec<&str> = rows.iter().take(5).map(|r| r.text.as_str()).collect();
        assert_eq!(names, ["Spaces", "s", "t", "p5", "p6"]);
        assert_eq!(rows[2].fold, Some((true, Click::ToggleTab(1))));
        assert_eq!(rows[2].detail, "2 panes");
        assert_ne!(rows[2].tone, Tone::Current);
        // Each pane one step further in, closable; a click focuses it.
        assert_eq!((rows[3].kind, rows[3].indent), (Kind::Pane, 2));
        assert_eq!(rows[3].click, Some(Click::Pane(1, 5)));
        assert_eq!(rows[3].button, Some(("×".into(), Click::ClosePane(1, 5))));
        assert_eq!(rows[4].tone, Tone::Current);
        // Folded: the panes are gone and the tab row is the current one.
        let rows = build(&spaces(false), &[], &[], &[], &Layouts::default());
        assert_eq!(rows[2].tone, Tone::Current);
        assert!(rows.iter().all(|r| r.kind != Kind::Pane));
    }

    #[test]
    fn rows_for_spaces_agents_and_background() {
        let spaces = vec![SpaceInfo {
            name: "ring".into(),
            fields: vec![("branch".into(), "main".into())],
            at: 1,
            current: true,
            mark: Some("●"),
            child: false,
            tabs: vec![
                TabInfo {
                    window: 1,
                    title: "zsh".into(),
                    current: true,
                    mark: None,
                    icon: String::new(),
                    detail: String::new(),
                    panes: Vec::new(),
                    expanded: true,
                },
                TabInfo {
                    window: 2,
                    title: "claude".into(),
                    current: false,
                    mark: Some("●"),
                    icon: "claude".into(),
                    detail: "needs you".into(),
                    panes: Vec::new(),
                    expanded: true,
                },
            ],
            expanded: true,
        }];
        let agents = vec![
            AgentInfo {
                state: "working".into(),
                app: "pi".into(),
                place: "api".into(),
                progress: Some(40),
                at: Click::Pane(2, 7u64),
                fields: vec![("$task".into(), "fix login".into())],
                key: "t1".into(),
                pinned: None,
                parent: None,
            },
            AgentInfo {
                state: "blocked".into(),
                app: "claude".into(),
                place: "ring".into(),
                progress: None,
                at: Click::Pane(2, 8u64),
                fields: Vec::new(),
                key: "t2".into(),
                pinned: None,
                parent: None,
            },
        ];
        let bg = vec![BackgroundInfo {
            id: "t9".into(),
            label: "web".into(),
            place: "~".into(),
        }];
        let machines = vec![MachineInfo {
            target: "me@vps".into(),
            open: false,
        }];
        let rows = build(&spaces, &agents, &bg, &machines, &Layouts::default());
        let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts[0], "Spaces");
        assert_eq!(rows[0].button, Some(("+".into(), Click::NewSpace)));
        assert_eq!(rows[0].extra, None);
        assert_eq!(texts[1], "ring");
        // Unfolded: the folder shows what's inside needs you; the current
        // terminal under it is the one marked current.
        assert_eq!(rows[1].tone, Tone::Alert);
        assert_eq!(rows[1].mark, "●");
        assert_eq!(rows[1].fold, Some((true, Click::ToggleSpace(1))));
        assert_eq!(rows[1].add, Some(Click::NewTabIn(1)));
        assert_eq!(rows[1].detail, "main");
        assert_eq!(
            rows[1].button,
            Some(("×".into(), Click::CloseSpace(1))),
            "a space closes from its row"
        );
        assert_eq!(rows[2].tone, Tone::Current);
        assert_eq!(rows[2].kind, Kind::Tab);
        assert_eq!(rows[2].button, Some(("×".into(), Click::CloseTab(1))));
        assert_eq!(rows[2].drag, Some(Drag::Tab(1)));
        assert_eq!(rows[3].tone, Tone::Alert);
        assert_eq!(rows[3].icon, "claude");
        assert_eq!(rows[3].detail, "needs you");
        let at = texts.iter().position(|t| *t == "Agents").unwrap();
        assert_eq!(rows[at].detail, "1 need you");
        // Blocked comes before working.
        assert_eq!(rows[at + 1].text, "claude");
        assert_eq!(rows[at + 1].state, "needs you");
        assert_eq!(rows[at + 2].state, "working 40%");
        assert_eq!(rows[at + 2].detail, "api");
        let m = texts.iter().position(|t| *t == "Machines").unwrap();
        assert_eq!(rows[m].button, Some(("+".into(), Click::AddMachine)));
        assert_eq!(rows[m + 1].text, "vps");
        assert_eq!(rows[m + 1].detail, "me");
        assert_eq!(rows[m + 1].click, Some(Click::Machine("me@vps".into())));
        assert_eq!(rows.last().unwrap().kind, Kind::Background);
        let last = rows.last().unwrap();
        let t = match &last.click {
            Some(Click::Terminal(t)) => t.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(last.button, Some(("×".into(), Click::StopTerminal(t))));
        let head = rows.iter().find(|r| r.text == "Background").unwrap();
        assert_eq!(
            head.button,
            Some(("Stop All".into(), Click::StopBackground))
        );
        assert_eq!(
            rows.last().unwrap().click,
            Some(Click::Terminal("t9".into()))
        );
        // Row layouts pick and order the values; missing ones drop out.
        let layouts = Layouts {
            space: RowLayout::parse("branch name | machine"),
            agent: RowLayout::parse("agent, $task | state nope"),
        };
        let rows = build(&spaces, &agents, &bg, &machines, &layouts);
        assert_eq!(rows[1].text, "main · ring");
        assert_eq!(rows[1].detail, "");
        let at = rows.iter().position(|r| r.text == "Agents").unwrap();
        assert_eq!(rows[at + 1].text, "claude");
        assert_eq!(rows[at + 2].text, "pi · fix login");
        assert_eq!(rows[at + 2].icon, "pi", "the logo still comes from the app");
        assert_eq!(rows[at + 2].detail, "working 40%");
        // Nothing to show: the name.
        let layouts = Layouts {
            space: RowLayout::parse("| branch"),
            ..Layouts::default()
        };
        let rows = build(&spaces, &agents, &bg, &machines, &layouts);
        assert_eq!(rows[1].text, "ring");
        assert_eq!(rows[1].detail, "main");
    }

    #[test]
    fn a_sleeping_space_says_so() {
        let space = |asleep: bool| SpaceInfo::<u32, u64> {
            name: "web".into(),
            fields: match asleep {
                true => vec![("asleep".into(), "asleep".into())],
                false => vec![],
            },
            at: 1,
            current: false,
            mark: None,
            tabs: vec![],
            expanded: true,
            child: false,
        };
        let rows = build(
            &[space(true), space(false)],
            &[],
            &[],
            &[],
            &Layouts::default(),
        );
        assert_eq!((rows[1].asleep, rows[1].detail.as_str()), (true, "asleep"));
        assert_eq!((rows[2].asleep, rows[2].detail.as_str()), (false, ""));
    }

    #[test]
    fn archived_button_only_with_archives() {
        let mut rows: Vec<Row<u32, u64>> = build(&[], &[], &[], &[], &Layouts::default());
        show_archived(&mut rows, 0);
        assert_eq!(rows[0].extra, None);
        show_archived(&mut rows, 1);
        assert_eq!(rows[0].extra, Some(("Archived".into(), Click::Archived)));
        assert_eq!(rows[0].button, Some(("+".into(), Click::NewSpace)));
    }

    #[test]
    fn places() {
        assert_eq!(short_place("/Users/x/code/ring/"), "ring");
        assert_eq!(short_place("/"), "/");
    }

    #[test]
    fn branch_from_git_head() {
        let dir = std::env::temp_dir().join(format!("ring-branch-{}", std::process::id()));
        let sub = dir.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/feat/x\n").unwrap();
        assert_eq!(git_branch(&sub).as_deref(), Some("feat/x"));
        std::fs::write(dir.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(git_branch(&dir).as_deref(), Some("0123456"));
        // A worktree checkout points at its gitdir.
        let wt = dir.join("wt");
        std::fs::create_dir_all(dir.join(".git/worktrees/wt")).unwrap();
        std::fs::write(dir.join(".git/worktrees/wt/HEAD"), "ref: refs/heads/w\n").unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../.git/worktrees/wt\n").unwrap();
        assert_eq!(git_branch(&wt).as_deref(), Some("w"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_task_has_the_branch_of_its_repositories() {
        use crate::taskfolder::tests::{acme, new};
        let (t, a) = acme("branch");
        assert_eq!(git_branch(&a), None);
        let two = ["api", "tools"].map(Into::into);
        let p = crate::taskfolder::make(&new(&a, &t.0.join("trees"), &two)).unwrap();
        assert_eq!(git_branch(&p).as_deref(), Some("feat/x"));
        std::fs::remove_dir_all(p.join("api")).unwrap();
        assert_eq!(git_branch(&p).as_deref(), Some("feat/x"));
    }

    #[test]
    fn pinned_agents_stay_on_top_in_their_order() {
        let agent = |key: &str, state: &str, pinned| AgentInfo::<u8, u8> {
            state: state.into(),
            app: key.into(),
            place: String::new(),
            progress: None,
            at: Click::NewAgent,
            fields: Vec::new(),
            key: key.into(),
            pinned,
            parent: None,
        };
        let agents = vec![
            agent("a", "blocked", None),
            agent("b", "", Some(1)),
            agent("c", "working", None),
            agent("d", "", Some(0)),
        ];
        let rows = build(&[], &agents, &[], &[], &Layouts::default());
        let names: Vec<&str> = rows
            .iter()
            .filter(|r| r.kind == Kind::Agent)
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(names, ["d", "b", "a", "c"]);
        let d = rows.iter().find(|r| r.text == "d").unwrap();
        assert!(d.pinned);
        assert_eq!(d.drag, Some(Drag::Agent("d".into())));
    }

    #[test]
    fn helpers_are_listed_under_their_agent() {
        let agent = |key: &str, state: &str, parent: Option<&str>| AgentInfo::<u8, u8> {
            state: state.into(),
            app: key.into(),
            place: String::new(),
            progress: None,
            at: Click::NewAgent,
            fields: Vec::new(),
            key: key.into(),
            pinned: None,
            parent: parent.map(String::from),
        };
        let agents = vec![
            agent("h1", "working", Some("boss")),
            agent("other", "", None),
            agent("h2", "blocked", Some("boss")),
            agent("boss", "", None),
            agent("orphan", "", Some("gone")),
            agent("sub", "", Some("h1")),
        ];
        let rows = build(&[], &agents, &[], &[], &Layouts::default());
        let tree: Vec<(&str, usize)> = rows
            .iter()
            .filter(|r| r.kind == Kind::Agent)
            .map(|r| (r.text.as_str(), r.indent))
            .collect();
        assert_eq!(
            tree,
            [
                ("other", 0),
                ("boss", 0),
                ("h2", 1),
                ("h1", 1),
                ("sub", 2),
                ("orphan", 0),
            ]
        );
    }

    #[test]
    fn sync_counts_ahead_and_behind_its_upstream() {
        assert_eq!(sync_label("0\t2\n").as_deref(), Some("↑2"));
        assert_eq!(sync_label("3\t1").as_deref(), Some("↑1 ↓3"));
        assert_eq!(sync_label("0\t0"), None);
        assert_eq!(sync_label("fatal"), None);
        let base = std::env::temp_dir().join(format!("ring-sidebar-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&base, &["init", "-q", "--bare", "origin.git"]);
        git(&base, &["clone", "-q", "origin.git", "work"]);
        let work = base.join("work");
        git(&work, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&work, &["push", "-q", "-u", "origin", "HEAD"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "two"]);
        // The first call starts the count; the answer comes a moment later.
        let mut label = git_sync_cached(&work);
        for _ in 0..100 {
            if label.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
            label = git_sync_cached(&work);
        }
        assert_eq!(label.as_deref(), Some("↑1"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
