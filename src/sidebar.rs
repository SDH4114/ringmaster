//! The sidebar (like Herdr's): spaces with their tabs, agents and their
//! status across every window, and core terminals no window shows.
//! This file builds the rows from plain data; main.rs draws and clicks.

/// What a click on a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Click<W, P> {
    /// Show this place (a window's tab) and bring its window to front.
    Window(W),
    /// Focus this pane in its window.
    Pane(W, P),
    /// Open a core terminal in a new tab.
    Terminal(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Section headings.
    Heading,
    Normal,
    Dim,
    /// The current tab.
    Current,
    /// Needs you (blocked, error).
    Alert,
    Working,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row<W, P> {
    pub mark: String,
    pub text: String,
    pub tone: Tone,
    pub indent: usize,
    pub click: Option<Click<W, P>>,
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
    /// Where a click goes (the tab the space shows).
    pub at: W,
    /// The space being looked at.
    pub current: bool,
    /// The most urgent agent mark among all its tabs.
    pub mark: Option<&'static str>,
    /// Listed under it (empty when the window draws a tab row).
    pub tabs: Vec<TabInfo<W>>,
}

/// An agent: a pane (or core terminal) whose program reports status.
pub struct AgentInfo<W, P> {
    pub state: String,
    pub app: String,
    pub place: String,
    pub progress: Option<u8>,
    pub at: Click<W, P>,
}

pub struct BackgroundInfo {
    pub id: String,
    pub label: String,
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

pub fn build<W: Clone, P: Clone>(
    spaces: &[SpaceInfo<W>],
    agents: &[AgentInfo<W, P>],
    background: &[BackgroundInfo],
) -> Vec<Row<W, P>> {
    let mut rows = Vec::new();
    let heading = |rows: &mut Vec<Row<W, P>>, text: &str| {
        if !rows.is_empty() {
            rows.push(Row {
                mark: String::new(),
                text: String::new(),
                tone: Tone::Dim,
                indent: 0,
                click: None,
            });
        }
        rows.push(Row {
            mark: String::new(),
            text: text.to_string(),
            tone: Tone::Heading,
            indent: 0,
            click: None,
        });
    };

    heading(&mut rows, "SPACES");
    for space in spaces {
        let (mark, tone) = match (space.mark, space.current) {
            (Some(m), _) => (m.to_string(), mark_tone(m)),
            (None, true) => ("›".to_string(), Tone::Current),
            (None, false) => (" ".to_string(), Tone::Normal),
        };
        rows.push(Row {
            mark,
            text: space.name.clone(),
            tone: if space.current { Tone::Current } else { tone },
            indent: 0,
            click: Some(Click::Window(space.at.clone())),
        });
        for tab in &space.tabs {
            let (mark, tone) = match (tab.mark, tab.current) {
                (Some(m), _) => (m.to_string(), mark_tone(m)),
                (None, true) => ("›".to_string(), Tone::Current),
                (None, false) => (" ".to_string(), Tone::Dim),
            };
            rows.push(Row {
                mark,
                text: tab.title.clone(),
                tone: if tab.current { Tone::Current } else { tone },
                indent: 1,
                click: Some(Click::Window(tab.window.clone())),
            });
        }
    }

    if !agents.is_empty() {
        heading(&mut rows, "AGENTS");
        // Most urgent first; stable otherwise.
        let mut order: Vec<&AgentInfo<W, P>> = agents.iter().collect();
        order.sort_by_key(|a| std::cmp::Reverse(urgency(&a.state)));
        for a in order {
            let (mark, tone) = mark_for(&a.state);
            let app = if a.app.is_empty() { "agent" } else { &a.app };
            let pct = a.progress.map(|p| format!(" {p}%")).unwrap_or_default();
            rows.push(Row {
                mark: mark.to_string(),
                text: format!("{app} {}{pct} · {}", a.state, a.place),
                tone,
                indent: 0,
                click: Some(a.at.clone()),
            });
        }
    }

    if !background.is_empty() {
        heading(&mut rows, "BACKGROUND");
        for b in background {
            rows.push(Row {
                mark: "▸".to_string(),
                text: format!("{} {}", b.id, b.label),
                tone: Tone::Normal,
                indent: 0,
                click: Some(Click::Terminal(b.id.clone())),
            });
        }
    }
    rows
}

fn mark_tone(mark: &str) -> Tone {
    match mark {
        "●" | "✕" => Tone::Alert,
        "✓" => Tone::Done,
        "◌" => Tone::Working,
        _ => Tone::Normal,
    }
}

fn urgency(state: &str) -> u8 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_for_spaces_agents_and_background() {
        let spaces = vec![SpaceInfo {
            name: "silk".into(),
            at: 1,
            current: true,
            mark: Some("●"),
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
        }];
        let rows = build(&spaces, &agents, &bg);
        let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts[0], "SPACES");
        assert_eq!(texts[1], "silk");
        assert_eq!(rows[1].tone, Tone::Current);
        assert_eq!(rows[1].mark, "●");
        assert_eq!(rows[2].mark, "›");
        assert_eq!(rows[3].tone, Tone::Alert);
        let agents_at = texts.iter().position(|t| *t == "AGENTS").unwrap();
        // Blocked comes before working.
        assert!(texts[agents_at + 1].starts_with("claude blocked"));
        assert_eq!(texts[agents_at + 2], "pi working 40% · api");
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
}
