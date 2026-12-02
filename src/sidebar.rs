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
    /// A folder (a worktree checkout) as a space: shown if a space is
    /// already there, else opened.
    Folder(String),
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
    /// Close a space (its terminals end): the × on its row.
    CloseSpace(W),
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
    /// An agent card: two lines (app and state, then where it is).
    Agent,
    Background,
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
        }
    }
}

/// One tab of a space.
pub struct TabInfo<W> {
    pub window: W,
    pub title: String,
    pub current: bool,
    /// The tab's most urgent agent mark, if any.
    pub mark: Option<&'static str>,
}

pub struct SpaceInfo<W> {
    pub name: String,
    /// Shown beside the name: git branch, machine.
    pub detail: String,
    /// Where a click goes (the tab the space shows).
    pub at: W,
    /// The space being looked at.
    pub current: bool,
    /// The most urgent agent mark among all its tabs.
    pub mark: Option<&'static str>,
    /// Listed under it (empty when the window draws a tab row).
    pub tabs: Vec<TabInfo<W>>,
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

pub fn build<W: Clone, P: Clone>(
    spaces: &[SpaceInfo<W>],
    agents: &[AgentInfo<W, P>],
    background: &[BackgroundInfo],
    machines: &[MachineInfo],
) -> Vec<Row<W, P>> {
    let mut rows = Vec::new();

    let mut head = Row::new(Kind::Heading, "Spaces");
    head.button = Some(("+".into(), Click::NewSpace));
    rows.push(head);
    for space in spaces {
        let mut row = Row::new(Kind::Space, space.name.clone());
        (row.mark, row.tone) = match (space.mark, space.current) {
            (Some(m), _) => (m.to_string(), mark_tone(m)),
            (None, true) => (String::new(), Tone::Current),
            (None, false) => (String::new(), Tone::Normal),
        };
        if space.current {
            row.tone = Tone::Current;
        }
        row.detail = space.detail.clone();
        row.indent = usize::from(space.child);
        row.click = Some(Click::Window(space.at.clone()));
        row.button = Some(("×".into(), Click::CloseSpace(space.at.clone())));
        rows.push(row);
        for tab in &space.tabs {
            let mut row = Row::new(Kind::Tab, tab.title.clone());
            (row.mark, row.tone) = match (tab.mark, tab.current) {
                (Some(m), _) => (m.to_string(), mark_tone(m)),
                (None, true) => ("›".to_string(), Tone::Current),
                (None, false) => (" ".to_string(), Tone::Dim),
            };
            if tab.current {
                row.tone = Tone::Current;
            }
            row.indent = 1 + usize::from(space.child);
            row.click = Some(Click::Window(tab.window.clone()));
            rows.push(row);
        }
    }

    {
        let mut head = Row::new(Kind::Heading, "Agents");
        head.button = Some(("+".into(), Click::NewAgent));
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
        // Most urgent first; stable otherwise.
        let mut order: Vec<&AgentInfo<W, P>> = agents.iter().collect();
        order.sort_by_key(|a| std::cmp::Reverse(urgency(&a.state)));
        for a in order {
            let (mark, tone) = mark_for(&a.state);
            let app = if a.app.is_empty() { "agent" } else { &a.app };
            let mut row = Row::new(Kind::Agent, app);
            row.mark = mark.to_string();
            row.tone = tone;
            row.state = match a.progress {
                Some(p) => format!("{} {p}%", state_words(&a.state)),
                None => state_words(&a.state).to_string(),
            };
            row.detail = a.place.clone();
            row.click = Some(a.at.clone());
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
        _ => Tone::Normal,
    }
}

pub fn urgency(state: &str) -> u8 {
    match state {
        "blocked" => 4,
        "error" => 3,
        "done" => 2,
        "working" => 1,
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

/// The git branch checked out in `dir` or a parent (reads `.git/HEAD`,
/// following a worktree's `.git` file). None outside a repo; a short
/// commit id when detached.
pub fn git_branch(dir: &std::path::Path) -> Option<String> {
    let mut d = Some(dir);
    while let Some(here) = d {
        let git = here.join(".git");
        let head = if git.is_dir() {
            std::fs::read_to_string(git.join("HEAD")).ok()
        } else if git.is_file() {
            // A worktree: "gitdir: <path>".
            let text = std::fs::read_to_string(&git).ok()?;
            let gitdir = text.strip_prefix("gitdir:")?.trim();
            let gitdir = here.join(gitdir);
            std::fs::read_to_string(gitdir.join("HEAD")).ok()
        } else {
            None
        };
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

    #[test]
    fn rows_for_spaces_agents_and_background() {
        let spaces = vec![SpaceInfo {
            name: "silk".into(),
            detail: "main".into(),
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
                },
                TabInfo {
                    window: 2,
                    title: "claude".into(),
                    current: false,
                    mark: Some("●"),
                },
            ],
        }];
        let agents = vec![
            AgentInfo {
                state: "working".into(),
                app: "pi".into(),
                place: "api".into(),
                progress: Some(40),
                at: Click::Pane(2, 7u64),
            },
            AgentInfo {
                state: "blocked".into(),
                app: "claude".into(),
                place: "silk".into(),
                progress: None,
                at: Click::Pane(2, 8u64),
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
        let rows = build(&spaces, &agents, &bg, &machines);
        let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts[0], "Spaces");
        assert_eq!(rows[0].button, Some(("+".into(), Click::NewSpace)));
        assert_eq!(texts[1], "silk");
        assert_eq!(rows[1].tone, Tone::Current);
        assert_eq!(rows[1].mark, "●");
        assert_eq!(rows[1].detail, "main");
        assert_eq!(
            rows[1].button,
            Some(("×".into(), Click::CloseSpace(1))),
            "a space closes from its row"
        );
        assert_eq!(rows[2].mark, "›");
        assert_eq!(rows[3].tone, Tone::Alert);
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
    }

    #[test]
    fn places() {
        assert_eq!(short_place("/Users/x/code/silk/"), "silk");
        assert_eq!(short_place("/"), "/");
    }

    #[test]
    fn branch_from_git_head() {
        let dir = std::env::temp_dir().join(format!("silk-branch-{}", std::process::id()));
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
}
