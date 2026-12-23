//! Ringmaster's own screens as buttons: the sidebar's Tools section, which
//! of them it shows (`sidebar_tools`), and what a tab that runs one is
//! drawn with. No I/O.

use crate::chrome::{CONFLICT_SYMBOL, PULL_SYMBOL};
use crate::engine::action::Action;

pub struct Tool {
    /// Its word in `sidebar_tools`.
    pub word: &'static str,
    /// Its switch in Settings > Layout.
    pub key: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    /// An SF Symbol.
    pub symbol: &'static str,
    /// The action it runs, as written in a keybind.
    action: &'static str,
}

/// All of them, in the order they start out in.
pub const TOOLS: [Tool; 10] = [
    Tool {
        word: "schedules",
        key: "tool:schedules",
        title: "Schedules",
        help: "In the sidebar's Tools: agents that get a prompt at a time",
        symbol: "calendar.badge.clock",
        action: "schedules",
    },
    Tool {
        word: "helpers",
        key: "tool:helpers",
        title: "Helpers",
        help: "In the sidebar's Tools: agents that other agents started, and their work",
        symbol: "person.2",
        action: "helpers",
    },
    Tool {
        word: "review",
        key: "tool:review",
        title: "Review Changes",
        help: "In the sidebar's Tools: the diff, with comments for an agent",
        symbol: "text.magnifyingglass",
        action: "review_changes",
    },
    Tool {
        word: "pull_request",
        key: "tool:pull_request",
        title: "Pull Request",
        help: "In the sidebar's Tools: the branch's pull request, its checks and comments",
        symbol: PULL_SYMBOL,
        action: "pull_request",
    },
    Tool {
        word: "worktrees",
        key: "tool:worktrees",
        title: "Worktrees",
        help: "In the sidebar's Tools: the checkouts there are, and which can go",
        symbol: "arrow.triangle.branch",
        action: "clean_worktrees",
    },
    Tool {
        word: "resources",
        key: "tool:resources",
        title: "Resources",
        help: "In the sidebar's Tools: CPU, memory and ports of every terminal",
        symbol: "cpu",
        action: "resources",
    },
    Tool {
        word: "sessions",
        key: "tool:sessions",
        title: "Sessions",
        help: "In the sidebar's Tools: go on with a saved conversation",
        symbol: "clock.arrow.circlepath",
        action: "chat_history",
    },
    Tool {
        word: "browser",
        key: "tool:browser",
        title: "Browser",
        help: "In the sidebar's Tools: a page in a tab",
        symbol: "globe",
        action: "open_browser",
    },
    Tool {
        word: "spending",
        key: "tool:spending",
        title: "Spending",
        help: "In the sidebar's Tools: what agents used, day by day",
        symbol: "chart.bar",
        action: "spending",
    },
    Tool {
        word: "extensions",
        key: "tool:extensions",
        title: "MCP & Skills",
        help: "In the sidebar's Tools: MCP servers, skills and plugins",
        symbol: "puzzlepiece.extension",
        action: "extensions",
    },
];

/// `sidebar_tools` as it starts out.
pub const DEFAULT: &str = "schedules helpers review pull_request worktrees resources sessions browser spending extensions";

/// `settings:tools` opens Settings at the switches.
pub const SETTINGS: &str = "tools";

impl Tool {
    pub fn action(&self) -> Action {
        Action::parse(self.action).expect("a tool's action is one")
    }

    /// Browser panes are WebKit's.
    pub fn here(&self) -> bool {
        cfg!(target_os = "macos") || self.word != "browser"
    }
}

/// The tools a `sidebar_tools` names, in its order: each once, words that
/// name none left out.
pub fn shown(setting: &str) -> Vec<&'static Tool> {
    let mut out: Vec<&'static Tool> = Vec::new();
    for word in setting.split_whitespace() {
        let found = TOOLS.iter().find(|t| t.word == word && t.here());
        if let Some(t) = found.filter(|t| !out.iter().any(|o| o.word == t.word)) {
            out.push(t);
        }
    }
    out
}

/// `sidebar_tools` with `tool` switched on or off. One that comes back goes
/// where it is in `TOOLS`, before the first that comes after it.
pub fn toggle(setting: &str, tool: &str) -> String {
    let words = TOOLS.map(|t| t.word);
    crate::settings::toggle_word(setting, tool, &words)
}

/// The tool whose row does `action`.
pub fn by_action(action: &Action) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.action() == *action)
}

/// Ringmaster's programs that run in tabs, with their symbols.
const PROGRAMS: [(&str, &str); 12] = [
    ("ring schedules", "calendar.badge.clock"),
    ("ring helpers", "person.2"),
    ("ring review", "text.magnifyingglass"),
    ("ring conflicts", CONFLICT_SYMBOL),
    ("ring pr", PULL_SYMBOL),
    ("ring worktrees", "arrow.triangle.branch"),
    ("ring top", "cpu"),
    ("ring spending", "chart.bar"),
    ("ring extensions", "puzzlepiece.extension"),
    ("ring browse", "globe"),
    ("ring edit", "doc.text"),
    ("ring view", "photo"),
];

/// Which of them a command starts (`/x/ring edit --hold-errors a.rs`).
pub fn program(command: &str) -> Option<&'static str> {
    let mut words = command.split_whitespace();
    let ring = words.next()?.rsplit('/').next() == Some("ring");
    let what = words.next().filter(|_| ring)?;
    let names = PROGRAMS.iter().map(|(name, _)| *name);
    names
        .into_iter()
        .find(|n| n.strip_prefix("ring ") == Some(what))
}

/// The symbol of a tab that runs `program` (one of those above).
pub fn symbol(program: &str) -> Option<&'static str> {
    let found = PROGRAMS.iter().find(|(name, _)| *name == program);
    found.map(|(_, symbol)| *symbol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(setting: &str) -> Vec<&'static str> {
        shown(setting).iter().map(|t| t.word).collect()
    }

    #[test]
    fn the_setting_picks_and_orders_the_tools() {
        let all: Vec<&str> = TOOLS.iter().map(|t| t.word).collect();
        assert_eq!(DEFAULT, all.join(" "));
        assert_eq!(
            shown(DEFAULT).len(),
            if cfg!(target_os = "macos") { 10 } else { 9 }
        );
        assert_eq!(words("spending  helpers"), ["spending", "helpers"]);
        assert_eq!(words("helpers kitchen Helpers helpers"), ["helpers"]);
        assert!(words("").is_empty() && words(" kitchen ").is_empty());
    }

    #[test]
    fn a_tool_is_switched_off_and_back_on() {
        let without = toggle(DEFAULT, "review");
        assert!(!without.contains("review"));
        assert_eq!(toggle(&without, "review"), DEFAULT, "back in its place");
        assert_eq!(toggle("", "resources"), "resources");
        assert_eq!(toggle("resources", "resources"), "");
        // The person's own order stays.
        assert_eq!(
            toggle("spending helpers", "sessions"),
            "sessions spending helpers"
        );
    }

    #[test]
    fn every_tool_has_an_action_and_is_found_by_it() {
        for t in &TOOLS {
            assert_eq!(by_action(&t.action()).map(|f| f.word), Some(t.word));
            assert_eq!(t.key, format!("tool:{}", t.word));
        }
        assert!(by_action(&Action::NewTab).is_none());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn every_symbol_is_there() {
        let tools = TOOLS.iter().map(|t| t.symbol);
        for s in tools.chain(PROGRAMS.iter().map(|(_, s)| *s)) {
            let weight = crate::symbols::Weight::Regular;
            assert!(crate::symbols::mask(s, 24, weight).is_some(), "{s}");
        }
    }

    #[test]
    fn a_tab_is_known_by_its_command() {
        assert_eq!(
            program("ring schedules --hold-errors"),
            Some("ring schedules")
        );
        assert_eq!(program("/a/b/ring edit claude.md"), Some("ring edit"));
        assert_eq!(program("ring pr 12"), Some("ring pr"));
        for other in [
            "ring",
            "ring chat claude",
            "zsh",
            "string edit",
            "vim ring edit",
            "",
        ] {
            assert_eq!(program(other), None, "{other}");
        }
        assert_eq!(symbol("ring view"), Some("photo"));
        assert_eq!(symbol("claude"), None);
    }
}
