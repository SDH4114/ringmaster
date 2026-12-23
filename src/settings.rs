//! The settings screen (like herdr-app's Settings): options in sections,
//! changed with the mouse or keys and written to `config.toml` (only the
//! changed line; comments and the rest of the file stay as they are).

use crate::config::Config;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Bool,
    /// One of these values.
    Choice(Vec<String>),
    Number {
        step: f64,
        min: f64,
        max: f64,
    },
    /// Text that is typed; what is shown while there is none.
    Text(&'static str),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub key: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub kind: Kind,
}

/// The section drawn as a gallery of theme cards (it has no rows).
pub const GALLERY: &str = "Themes";
/// The section that lists quick commands (edit, delete, new) instead of
/// option rows.
pub const COMMANDS: &str = "Commands";
/// The section about agents: its footer opens agents.toml.
pub const AGENTS: &str = "Agents";
pub const WORKTREES: &str = "Worktrees";
/// The section about speaking instead of typing (macOS).
pub const DICTATION: &str = "Dictation";
/// The section for the right end of the tab row (`tab_bar_status`).
pub const STATUS: &str = "Status Bar";

pub struct Section {
    pub title: &'static str,
    pub items: Vec<Item>,
}

/// Which section `name` means: its title in small letters, `status_bar`.
pub fn section_at(name: &str) -> Option<usize> {
    let known = sections(Vec::new(), Vec::new(), Vec::new());
    let small = |s: &Section| s.title.to_lowercase().replace(' ', "_");
    known.iter().position(|s| small(s) == name)
}

fn choice(values: &[&str]) -> Kind {
    Kind::Choice(values.iter().map(|s| s.to_string()).collect())
}

fn item(key: &'static str, title: &'static str, help: &'static str, kind: Kind) -> Item {
    Item {
        key,
        title,
        help,
        kind,
    }
}

/// Every section and option. `themes`, `fonts`, `sounds`: what can be
/// picked (found on this Mac).
pub fn sections(themes: Vec<String>, fonts: Vec<String>, sounds: Vec<String>) -> Vec<Section> {
    let mut sound_choices = vec![String::new()];
    sound_choices.extend(sounds);
    let num = |step, min, max| Kind::Number { step, min, max };
    vec![
        Section {
            title: "General",
            items: vec![
                item(
                    "interface",
                    "Interface",
                    "app: chats and buttons · terminal: all as text",
                    choice(&["app", "terminal"]),
                ),
                item(
                    "view_text_size",
                    "Text size in chats and screens",
                    "In percent of the interface's text",
                    num(10.0, 70.0, 250.0),
                ),
                item(
                    "chat_width",
                    "Width of chats",
                    "full: the whole pane · column: a column in the middle",
                    choice(&["full", "column"]),
                ),
                item(
                    "window_save_state",
                    "Reopen windows",
                    "After quitting with Cmd+Q",
                    choice(&["always", "default", "never"]),
                ),
                item(
                    "core",
                    "Keep terminals running",
                    "Shells survive closing windows (new terminals)",
                    Kind::Bool,
                ),
                item(
                    "move_follows_folder",
                    "Moved shells follow the folder",
                    "A shell moved to another space goes to its folder",
                    Kind::Bool,
                ),
                item(
                    "confirm_close",
                    "Ask before closing",
                    "When a program still runs",
                    Kind::Bool,
                ),
                item(
                    "undo_timeout",
                    "Undo close for",
                    "Seconds a closed tab can come back",
                    num(1.0, 0.0, 60.0),
                ),
                item(
                    "update_check",
                    "Check for updates",
                    "Looks for a newer Ringmaster on GitHub once a day",
                    Kind::Bool,
                ),
            ],
        },
        Section {
            title: "Appearance",
            items: vec![
                item(
                    "theme",
                    "Theme",
                    "Colors of terminals and the interface",
                    Kind::Choice(themes),
                ),
                item(
                    "theme_follow_system",
                    "Match Light and Dark Mode",
                    "Themes with a light and a dark version switch with macOS",
                    Kind::Bool,
                ),
                item(
                    "font_family",
                    "Font",
                    "Terminal and interface",
                    Kind::Choice(fonts),
                ),
                item("font_size", "Font size", "In points", num(1.0, 6.0, 48.0)),
                item(
                    "font_ligatures",
                    "Ligatures",
                    "Draw -> != === as one glyph",
                    Kind::Bool,
                ),
                item(
                    "background_opacity",
                    "Background opacity",
                    "1 = opaque",
                    num(0.05, 0.2, 1.0),
                ),
                item(
                    "background_blur",
                    "Background blur",
                    "Blur behind see-through windows",
                    num(5.0, 0.0, 60.0),
                ),
                item(
                    "liquid_glass",
                    "Liquid Glass",
                    "Sidebar, tabs and menus on glass (macOS 26+)",
                    Kind::Bool,
                ),
                item(
                    "unfocused_split_opacity",
                    "Unfocused splits",
                    "How bright other panes are",
                    num(0.05, 0.3, 1.0),
                ),
            ],
        },
        Section {
            title: GALLERY,
            items: Vec::new(),
        },
        Section {
            title: "Layout",
            items: vec![
                item(
                    "sidebar",
                    "Sidebar",
                    "Spaces, agents and background terminals (Cmd+\\)",
                    Kind::Bool,
                ),
                item(
                    "sidebar_width",
                    "Sidebar width",
                    "In columns",
                    num(2.0, 16.0, 80.0),
                ),
                item(
                    "tab_bar",
                    "Tab row",
                    "Tabs above the panes (auto = with two tabs or more)",
                    choice(&["always", "auto", "never"]),
                ),
                item(
                    "pane_header",
                    "Pane headers",
                    "Title and buttons above each pane (auto = when split)",
                    choice(&["auto", "always", "never"]),
                ),
                item(
                    "pull_request_status",
                    "Pull request status",
                    "How they stand, in Changes and in chats, asked through your gh or glab",
                    Kind::Bool,
                ),
                item(
                    "padding",
                    "Padding",
                    "Space around the terminal text, points",
                    num(2.0, 0.0, 40.0),
                ),
            ]
            .into_iter()
            .chain(tool_rows())
            .collect(),
        },
        Section {
            title: STATUS,
            items: vec![
                item(
                    "status:zoom",
                    "Zoom",
                    "Shows when a pane is zoomed",
                    Kind::Bool,
                ),
                item(
                    "status:space",
                    "Space",
                    "The current space's name",
                    Kind::Bool,
                ),
                item(
                    "status:resources",
                    "Resources",
                    "CPU and memory of everything in the terminals",
                    Kind::Bool,
                ),
                item(
                    "status:awake",
                    "Kept awake",
                    "Says so while the computer is kept from sleeping (see Agents)",
                    Kind::Bool,
                ),
                item("status:time", "Clock", "The time of day", Kind::Bool),
                item(
                    "status:host",
                    "Server",
                    "The machine's name in a space on an SSH machine",
                    Kind::Bool,
                ),
            ],
        },
        Section {
            title: "Usage",
            items: vec![
                item(
                    "usage_bar",
                    "Usage bar",
                    "Plan limits (5 hours, week) at the bottom of the window",
                    Kind::Bool,
                ),
                // One row per agent, in the bar's order (main.rs sorts
                // them); ⌥↑ ⌥↓ move the selected one.
                item(
                    "usage:claude",
                    "Claude Code",
                    "Needs `ring integration install claude` · ⌥↑ ⌥↓ move",
                    Kind::Bool,
                ),
                item(
                    "usage:codex",
                    "Codex",
                    "Asked from Codex every few minutes · ⌥↑ ⌥↓ move",
                    Kind::Bool,
                ),
                item(
                    "usage:opencode",
                    "OpenCode",
                    "Today's cost and tokens (no plan limits) · ⌥↑ ⌥↓ move",
                    Kind::Bool,
                ),
                item(
                    "usage:agy",
                    "Antigravity (agy)",
                    "Weekly quota from `agy usage` · ⌥↑ ⌥↓ move",
                    Kind::Bool,
                ),
                item(
                    "usage_five_hour",
                    "5-hour limit",
                    "The limit that starts over every five hours",
                    Kind::Bool,
                ),
                item(
                    "usage_week",
                    "Weekly limit",
                    "The limit that starts over every week",
                    Kind::Bool,
                ),
                item(
                    "usage_style",
                    "Look",
                    "Meters with percents, or percents only",
                    choice(&["bars", "text"]),
                ),
                item(
                    "usage_resets",
                    "Reset times",
                    "When each limit starts over",
                    Kind::Bool,
                ),
                item(
                    "spending_history",
                    "Spending history",
                    "What each turn of a chat used, on this computer (Window > Spending…)",
                    Kind::Bool,
                ),
            ],
        },
        Section {
            title: AGENTS,
            items: vec![
                item(
                    "agent_toasts",
                    "Toasts",
                    "A notice in the window when an agent finishes or needs you",
                    Kind::Bool,
                ),
                item(
                    "notify_finished",
                    "Alert when finished",
                    "Notify, toast and sound when an agent finishes",
                    Kind::Bool,
                ),
                item(
                    "notify_needs_you",
                    "Alert when it needs you",
                    "Notify, toast and sound when an agent waits for you or fails",
                    Kind::Bool,
                ),
                item(
                    "desktop_notifications",
                    "System notifications",
                    "When Ringmaster is in the background",
                    Kind::Bool,
                ),
                item(
                    "sound_done",
                    "Sound: finished",
                    "Played when an agent finishes",
                    Kind::Choice(sound_choices.clone()),
                ),
                item(
                    "sound_blocked",
                    "Sound: needs you",
                    "Played when an agent waits for you",
                    Kind::Choice(sound_choices),
                ),
                item(
                    "command_notify_after",
                    "Long commands",
                    "Seconds a command runs before it says it's done (0 = never)",
                    num(5.0, 0.0, 600.0),
                ),
                item(
                    "agent_view",
                    "Agents open as",
                    "auto: as General > Interface · chat · terminal: the agent's own",
                    choice(&["auto", "chat", "terminal"]),
                ),
                item(
                    "continue_after_limit",
                    "Go on after a usage limit",
                    "A chat that hit the plan's limit goes on by itself when it resets",
                    Kind::Bool,
                ),
                item(
                    "chat_idle_stop",
                    "Stop idle chat agents",
                    "After this many minutes; the next message starts it again (0 = never)",
                    num(15.0, 0.0, 1440.0),
                ),
                item(
                    "chat_snapshots",
                    "Undo for chats",
                    "Keeps the project's files before and after each turn (not ignored ones)",
                    Kind::Bool,
                ),
                item(
                    "chat_diagrams",
                    "Diagrams in chats",
                    "Draws Mermaid diagrams and charts in answers; off shows their code",
                    Kind::Bool,
                ),
                item(
                    "keep_awake",
                    "Keep the computer awake",
                    "agents: while one works · on: while Ringmaster is open",
                    choice(&crate::config::KEEP_AWAKE),
                ),
                item(
                    "agent_approvals",
                    "Agents approve helpers",
                    "safe: listed commands only (agent_safe_commands) · all · off: only you",
                    choice(&["safe", "all", "off"]),
                ),
                item(
                    "agent_helpers_max",
                    "Helpers per agent",
                    "Most helper agents one agent has at once; more wait for a place",
                    num(1.0, 1.0, 16.0),
                ),
            ],
        },
        Section {
            title: WORKTREES,
            items: vec![
                item(
                    "branch_prefix",
                    "Branch prefix",
                    "Before the names of branches Ringmaster makes, me/ for example",
                    Kind::Text("None"),
                ),
                item(
                    "worktree_teardown",
                    "Teardown scripts",
                    "A project's own, before its worktree is deleted · ask: shows it first",
                    choice(&crate::projectsetup::TEARDOWN),
                ),
                item(
                    "worktree_cleanup",
                    "Clean up automatically",
                    "ask: says which could go · auto: removes merged or pushed ones",
                    choice(&crate::trees::clean::MODES),
                ),
                item(
                    "worktree_cleanup_days",
                    "Untouched for",
                    "Days. Changes, unpushed work, own files, pinned or locked: always stay",
                    num(1.0, 1.0, 365.0),
                ),
            ],
        },
        Section {
            title: COMMANDS,
            items: Vec::new(),
        },
        Section {
            title: crate::shortcuts::SECTION,
            items: Vec::new(),
        },
        #[cfg(target_os = "macos")]
        Section {
            title: DICTATION,
            items: vec![
                item(
                    "dictation_language",
                    "Language",
                    "Speech becomes text on this Mac; nothing is recorded or sent",
                    choice(&[crate::dictation::SYSTEM]),
                ),
                item(
                    "dictation_silence",
                    "Stop after a silence",
                    "Seconds without a word until the microphone goes off (0 = never)",
                    num(1.0, 0.0, 60.0),
                ),
            ],
        },
        Section {
            title: "Cursor",
            items: vec![
                item(
                    "cursor_style",
                    "Shape",
                    "At the shell prompt it's a bar while Bar cursor at prompt is on",
                    choice(&["block", "bar", "underline"]),
                ),
                item("cursor_blink", "Blinks", "", Kind::Bool),
                item(
                    "shell_cursor",
                    "Bar cursor at prompt",
                    "With shell integration, like Ghostty (new terminals)",
                    Kind::Bool,
                ),
                item(
                    "cursor_click_to_move",
                    "Click moves cursor",
                    "Clicking in the command you type moves the cursor there",
                    Kind::Bool,
                ),
            ],
        },
        Section {
            title: "Editor",
            items: vec![
                item(
                    "editor_autosave",
                    "Autosave",
                    "focus: when you leave the file or pane · delay: 1 s after typing",
                    choice(&crate::config::EDITOR_AUTOSAVE),
                ),
                item(
                    "editor_format_on_save",
                    "Format on save",
                    "With rustfmt, prettier, ruff… if installed, or your [formatters]",
                    Kind::Bool,
                ),
            ],
        },
        Section {
            title: "Terminal",
            items: vec![
                item(
                    "scrollback_lines",
                    "Scrollback",
                    "Lines kept per pane",
                    num(1000.0, 1000.0, 200000.0),
                ),
                item(
                    "mouse_scroll_multiplier",
                    "Scroll speed",
                    "",
                    num(0.25, 0.25, 10.0),
                ),
                item("copy_on_select", "Copy on select", "", Kind::Bool),
                item(
                    "clear_to_scrollback",
                    "Clear keeps history",
                    "clear at a prompt moves the screen up",
                    Kind::Bool,
                ),
                item(
                    "inline_images",
                    "Inline images",
                    "Pictures sent as SIXEL or by imgcat",
                    Kind::Bool,
                ),
                item(
                    "scrollback_restore",
                    "Restore scrollback",
                    "after Quit and relaunch",
                    Kind::Bool,
                ),
                item(
                    "option_as_alt",
                    "Option as Alt",
                    "Option+key sends Esc+key",
                    Kind::Bool,
                ),
                item(
                    "mouse_reporting",
                    "Mouse in programs",
                    "Programs like vim get mouse clicks",
                    Kind::Bool,
                ),
                item(
                    "clipboard_write",
                    "Programs may copy",
                    "OSC 52 writes the clipboard",
                    Kind::Bool,
                ),
                item(
                    "shell_integration",
                    "Shell integration",
                    "Prompt marks, folder and title (new terminals)",
                    Kind::Bool,
                ),
            ],
        },
    ]
}

/// A switch for each row of the sidebar's Tools.
fn tool_rows() -> impl Iterator<Item = Item> {
    let here = crate::tools::TOOLS.iter().filter(|t| t.here());
    here.map(|t| item(t.key, t.title, t.help, Kind::Bool))
}

/// Settings at the Tools switches: the section and the first of them.
pub fn tools_at(sections: &[Section]) -> Option<(usize, usize)> {
    let tool = |i: &Item| i.key.starts_with("tool:");
    let mut all = sections.iter().enumerate();
    all.find_map(|(n, s)| Some((n, s.items.iter().position(tool)?)))
}

/// The first row shown of a list with room for `fit` rows, so that the
/// selected one is in view.
pub fn top_row(top: usize, selected: usize, fit: usize) -> usize {
    let least = (selected + 1).saturating_sub(fit.max(1));
    top.clamp(least, selected.max(least))
}

/// The wheel went `lines` down: the first row shown and the selected one,
/// which stays in view.
pub fn wheel(
    (top, selected): (usize, usize),
    fit: usize,
    total: usize,
    lines: isize,
) -> (usize, usize) {
    let fit = fit.max(1);
    let most = total.saturating_sub(fit);
    let top = top_row(top, selected, fit);
    let top = top.saturating_add_signed(lines).min(most);
    (top, selected.clamp(top, top + fit - 1))
}

/// Every config key Settings changes, for Reset to Defaults: options
/// only (quick commands, machines, keybinds and spaces stay).
pub fn reset_keys() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = sections(Vec::new(), Vec::new(), Vec::new())
        .iter()
        .flat_map(|s| s.items.iter().map(|i| i.key))
        .filter(|k| {
            !["status:", "usage:", "tool:"]
                .iter()
                .any(|p| k.starts_with(p))
        })
        .collect();
    keys.extend(["tab_bar_status", "tab_bar_command_interval", "usage_order"]);
    keys.push("sidebar_tools");
    keys.extend(crate::usage::AGENTS.iter().map(|(id, _)| usage_key(id)));
    keys
}

/// `text` without the top-level lines of `keys` (comments, tables and
/// other options kept as they are).
pub fn remove_keys(text: &str, keys: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut in_table = false;
    for l in text.lines() {
        let t = l.trim_start();
        if t.starts_with('[') {
            in_table = true;
        }
        let key = t
            .split_once('=')
            .map(|(k, _)| k.trim())
            .filter(|_| !t.starts_with('#') && !in_table);
        if key.is_some_and(|k| keys.contains(&k)) {
            continue;
        }
        out.push(l);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Reset to Defaults: takes every Settings option out of config.toml, so
/// the built-in defaults apply again.
pub fn reset() -> Result<(), String> {
    let path = crate::config::ensure_starter_files().map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let new = remove_keys(&text, &reset_keys());
    toml::from_str::<toml::Value>(&new).map_err(|e| format!("config.toml: {e}"))?;
    crate::config::replace(&path, &new)
}

/// The words of `tab_bar_status` a Status row turns on and off.
const STATUS_WORDS: [&str; 7] = [
    "zoom",
    "space",
    "resources",
    "awake",
    "time",
    "host",
    "command",
];

/// Whether `word` is in `status` (`time` also as `time:<format>`).
fn status_has(status: &str, word: &str) -> bool {
    status
        .split_whitespace()
        .any(|w| w == word || w.split_once(':').is_some_and(|(k, _)| k == word))
}

/// `status` with `word` on or off, in the usual order (other words kept
/// where they are, a `time:<format>` kept as it is).
fn status_toggle(status: &str, word: &str) -> String {
    toggle_word(status, word, &STATUS_WORDS)
}

/// A list of words with `word` on or off, `known` being their usual order.
pub fn toggle_word(list: &str, word: &str, known: &[&str]) -> String {
    let mut words: Vec<String> = list.split_whitespace().map(str::to_string).collect();
    if status_has(list, word) {
        words.retain(|w| w != word && !w.starts_with(&format!("{word}:")));
    } else {
        // Before the first known word that comes after it, else at the end.
        let rank = |w: &str| {
            let k = w.split_once(':').map_or(w, |(k, _)| k);
            known.iter().position(|s| *s == k)
        };
        let mine = rank(word);
        let at = words
            .iter()
            .position(|w| rank(w).zip(mine).is_some_and(|(r, m)| r > m))
            .unwrap_or(words.len());
        words.insert(at, word.to_string());
    }
    words.join(" ")
}

/// The config.toml line `delta` steps of `item` writes: (key, value).
/// Status rows (`status:<word>`) all write `tab_bar_status`.
pub fn change(cfg: &Config, item: &Item, delta: i32) -> (&'static str, String) {
    if let Some(word) = item.key.strip_prefix("status:") {
        return (
            "tab_bar_status",
            toml_string(&status_toggle(&cfg.tab_bar_status, word)),
        );
    }
    if let Some(word) = item.key.strip_prefix("tool:") {
        let words = crate::tools::toggle(&cfg.sidebar_tools, word);
        return ("sidebar_tools", toml_string(&words));
    }
    if let Some(id) = item.key.strip_prefix("usage:") {
        let on = crate::usage::picked(cfg, id);
        return (usage_key(id), (!on).to_string());
    }
    let now = current(cfg, item.key);
    (item.key, step(&item.kind, &now, delta))
}

/// The config key that shows agent `id` in the usage bar.
pub fn usage_key(id: &str) -> &'static str {
    match id {
        "claude" => "usage_claude",
        "codex" => "usage_codex",
        "opencode" => "usage_opencode",
        _ => "usage_agy",
    }
}

/// Puts the Usage section's agent rows in the bar's order.
pub fn sort_usage_rows(sections: &mut [Section], order: &str) {
    let order = crate::usage::order(order);
    for s in sections {
        let rows: Vec<usize> = (0..s.items.len())
            .filter(|&i| s.items[i].key.starts_with("usage:"))
            .collect();
        let Some(&first) = rows.first() else { continue };
        let mut agents: Vec<Item> = rows.iter().rev().map(|&i| s.items.remove(i)).collect();
        agents.sort_by_key(|it| {
            let id = it.key.trim_start_matches("usage:");
            order.iter().position(|o| *o == id)
        });
        for (n, it) in agents.into_iter().enumerate() {
            s.items.insert(first + n, it);
        }
    }
}

/// The option's current value as shown (and as written, minus quotes).
pub fn current(cfg: &Config, key: &str) -> String {
    let b = |v: bool| if v { "on" } else { "off" }.to_string();
    let n = |v: f64| {
        if v.fract() == 0.0 {
            format!("{v:.0}")
        } else {
            let s = format!("{v:.2}");
            s.trim_end_matches('0').to_string()
        }
    };
    match key {
        "theme" => cfg.theme.clone(),
        "font_family" => cfg.font_family.clone(),
        "font_size" => n(cfg.font_size as f64),
        "font_ligatures" => b(cfg.font_ligatures),
        "background_opacity" => n(cfg.background_opacity as f64),
        "background_blur" => n(cfg.background_blur as f64),
        "liquid_glass" => b(cfg.liquid_glass),
        "padding" => n(cfg.padding as f64),
        "cursor_style" => cfg.cursor_style.clone(),
        "cursor_blink" => b(cfg.cursor_blink),
        "unfocused_split_opacity" => n(cfg.unfocused_split_opacity as f64),
        "sidebar" => b(cfg.sidebar),
        "sidebar_width" => n(cfg.sidebar_width as f64),
        "tab_bar" => cfg.tab_bar.clone(),
        "pane_header" => cfg.pane_header.clone(),
        "window_save_state" => cfg.window_save_state.clone(),
        "confirm_close" => b(cfg.confirm_close),
        "move_follows_folder" => b(cfg.move_follows_folder),
        "undo_timeout" => n(cfg.undo_timeout as f64),
        "agent_toasts" => b(cfg.agent_toasts),
        "notify_finished" => b(cfg.notify_finished),
        "notify_needs_you" => b(cfg.notify_needs_you),
        "usage_bar" => b(cfg.usage_bar),
        "usage_claude" => b(cfg.usage_claude),
        "usage_codex" => b(cfg.usage_codex),
        "usage_opencode" => b(cfg.usage_opencode),
        "usage_agy" => b(cfg.usage_agy),
        "spending_history" => b(cfg.spending_history),
        k if k.starts_with("tool:") => b(status_has(&cfg.sidebar_tools, &k[5..])),
        k if k.starts_with("usage:") => b(crate::usage::picked(cfg, &k[6..])),
        "usage_style" => cfg.usage_style.clone(),
        "usage_resets" => b(cfg.usage_resets),
        "usage_five_hour" => b(cfg.usage_five_hour),
        "usage_week" => b(cfg.usage_week),
        "usage_order" => cfg.usage_order.clone(),
        "desktop_notifications" => b(cfg.desktop_notifications),
        "theme_follow_system" => b(cfg.theme_follow_system),
        "update_check" => b(cfg.update_check),
        "pull_request_status" => b(cfg.pull_request_status),
        "command_notify_after" => n(cfg.command_notify_after as f64),
        "agent_view" => cfg.agent_view.clone(),
        "interface" => cfg.interface.clone(),
        "view_text_size" => n(cfg.view_text_size as f64),
        "chat_width" => cfg.chat_width.clone(),
        "continue_after_limit" => b(cfg.continue_after_limit),
        "chat_idle_stop" => n(cfg.chat_idle_stop as f64),
        "chat_snapshots" => b(cfg.chat_snapshots),
        "branch_prefix" => cfg.branch_prefix.clone(),
        "chat_diagrams" => b(cfg.chat_diagrams),
        "worktree_teardown" => cfg.worktree_teardown.clone(),
        "worktree_cleanup" => cfg.worktree_cleanup.clone(),
        "worktree_cleanup_days" => n(cfg.worktree_cleanup_days as f64),
        "dictation_language" => match cfg.dictation_language.as_str() {
            "" => crate::dictation::SYSTEM.to_string(),
            l => l.to_string(),
        },
        "dictation_silence" => n(cfg.dictation_silence as f64),
        "keep_awake" => cfg.keep_awake.clone(),
        "agent_approvals" => cfg.agent_approvals.clone(),
        "agent_helpers_max" => n(cfg.agent_helpers_max as f64),
        "sound_done" => cfg.sound_done.clone(),
        "sound_blocked" => cfg.sound_blocked.clone(),
        "core" => b(cfg.core),
        "scrollback_lines" => n(cfg.scrollback_lines as f64),
        "mouse_scroll_multiplier" => n(cfg.mouse_scroll_multiplier),
        "copy_on_select" => b(cfg.copy_on_select),
        "cursor_click_to_move" => b(cfg.cursor_click_to_move),
        "clear_to_scrollback" => b(cfg.clear_to_scrollback),
        "inline_images" => b(cfg.inline_images),
        "scrollback_restore" => b(cfg.scrollback_restore),
        "option_as_alt" => b(cfg.option_as_alt),
        "mouse_reporting" => b(cfg.mouse_reporting),
        "clipboard_write" => b(cfg.clipboard_write),
        "editor_autosave" => cfg.editor_autosave.clone(),
        "editor_format_on_save" => b(cfg.editor_format_on_save),
        "shell_integration" => b(cfg.shell_integration),
        "shell_cursor" => b(cfg.shell_cursor),
        "tab_bar_command_interval" => n(cfg.tab_bar_command_interval),
        k => match k.strip_prefix("status:") {
            Some(word) => b(status_has(&cfg.tab_bar_status, word)),
            None => String::new(),
        },
    }
}

/// The value `delta` steps from `now` (wraps for choices, clamps for
/// numbers, flips for switches), as a TOML literal for config.toml.
/// The Font row's choices: the fonts on this Mac in a fixed order, so ‹ ›
/// walk a full circle. The current font joins at the end only when the
/// list lacks it (a path, an uninstalled family): it once went first,
/// and as the list was rebuilt after each step, › bounced between the
/// first two fonts.
pub fn font_choices(available: &[String], current: &str) -> Vec<String> {
    let mut fonts: Vec<String> = Vec::new();
    for f in available {
        // A name config.toml takes ("Fira Code", not "Fira Code (built in)").
        let f = f.strip_suffix(" (built in)").unwrap_or(f).to_string();
        if !fonts.contains(&f) {
            fonts.push(f);
        }
    }
    let current = current.trim();
    if !current.is_empty() && !fonts.iter().any(|f| f == current) {
        fonts.push(current.to_string());
    }
    fonts
}

pub fn step(kind: &Kind, now: &str, delta: i32) -> String {
    match kind {
        Kind::Bool => (now != "on").to_string(),
        Kind::Text(_) => toml_string(now),
        Kind::Choice(values) => {
            let n = values.len().max(1) as i32;
            let i = values.iter().position(|v| v == now).map_or(0, |i| i as i32);
            let next = values
                .get((i + delta).rem_euclid(n) as usize)
                .cloned()
                .unwrap_or_default();
            toml_string(&next)
        }
        Kind::Number { step, min, max } => {
            let v: f64 = now.parse().unwrap_or(*min);
            let v = (v + step * delta as f64).clamp(*min, *max);
            // Round away float noise (0.1 + 0.2).
            let v = (v * 1000.0).round() / 1000.0;
            if step.fract() == 0.0 && v.fract() == 0.0 {
                format!("{v:.0}")
            } else {
                format!("{v}")
            }
        }
    }
}

/// The line of config.toml for a typed value, or why it can't be one.
pub fn typed(key: &str, text: &str) -> Result<String, String> {
    if key == "branch_prefix" {
        crate::branchname::check_prefix(text)?;
    }
    Ok(toml_string(text))
}

/// `theme = <this>` for a theme picked by name.
pub fn theme_value(name: &str) -> String {
    toml_string(name)
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `text` (a config.toml) with `key = value`: the existing line is
/// replaced (the first one not commented out and not inside a table),
/// else the line is added before the first table.
pub fn upsert(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let mut out: Vec<String> = Vec::new();
    let mut done = false;
    let mut in_table = false;
    for l in text.lines() {
        let t = l.trim_start();
        if t.starts_with('[') {
            if !done {
                out.push(line.clone());
                done = true;
            }
            in_table = true;
        }
        let this_key = t
            .split_once('=')
            .map(|(k, _)| k.trim())
            .filter(|_| !t.starts_with('#') && !in_table);
        if !done && this_key == Some(key) {
            out.push(line.clone());
            done = true;
            continue;
        }
        out.push(l.to_string());
    }
    if !done {
        out.push(line);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Writes one option to the user's config.toml (creating the starter
/// files first if there are none).
pub fn save(key: &str, value: &str) -> Result<(), String> {
    let path = crate::config::ensure_starter_files().map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let new = upsert(&text, key, value);
    // Never write a file that no longer parses.
    toml::from_str::<toml::Value>(&new).map_err(|e| format!("config.toml: {e}"))?;
    crate::config::replace(&path, &new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_agents_are_rows_in_the_bar_order() {
        let mut secs = sections(Vec::new(), Vec::new(), Vec::new());
        sort_usage_rows(&mut secs, "agy codex");
        let usage = secs.iter().find(|s| s.title == "Usage").unwrap();
        let keys: Vec<&str> = usage
            .items
            .iter()
            .map(|i| i.key)
            .filter(|k| k.starts_with("usage:"))
            .collect();
        assert_eq!(
            keys,
            ["usage:agy", "usage:codex", "usage:claude", "usage:opencode"]
        );
        assert!(usage.items.iter().all(|i| i.key != "usage_order"));
        let mut cfg = Config::default();
        let agy = usage.items.iter().find(|i| i.key == "usage:agy").unwrap();
        assert_eq!(current(&cfg, agy.key), "off");
        assert_eq!(change(&cfg, agy, 1), ("usage_agy", "true".to_string()));
        cfg.usage_agy = true;
        assert_eq!(current(&cfg, agy.key), "on");
        assert_eq!(change(&cfg, agy, -1), ("usage_agy", "false".to_string()));
        let reset = reset_keys();
        for k in ["usage_agy", "usage_claude", "usage_order"] {
            assert!(reset.contains(&k), "{k}");
        }
        assert!(!reset.iter().any(|k| k.starts_with("usage:")));
    }

    #[test]
    fn stepping_fonts_walks_a_full_circle() {
        let on_mac: Vec<String> = [
            "JetBrains Mono (built in)",
            "Fira Code (built in)",
            "Menlo",
            "PT Mono",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // Step › from each pick, rebuilding the list each time like the
        // Settings screen does: every font comes once, then it wraps.
        let mut now = "Menlo".to_string();
        let mut seen = Vec::new();
        for _ in 0..4 {
            let kind = Kind::Choice(font_choices(&on_mac, &now));
            now = step(&kind, &now, 1).trim_matches('"').to_string();
            seen.push(now.clone());
        }
        assert_eq!(seen, ["PT Mono", "JetBrains Mono", "Fira Code", "Menlo"]);
        // ‹ from the first wraps to the last.
        let kind = Kind::Choice(font_choices(&on_mac, "JetBrains Mono"));
        assert_eq!(step(&kind, "JetBrains Mono", -1), "\"PT Mono\"");
        // A font the list lacks is kept, at the end.
        let list = font_choices(&on_mac, "/fonts/My.ttf");
        assert_eq!(list.last().map(String::as_str), Some("/fonts/My.ttf"));
        assert_eq!(list[0], "JetBrains Mono");
    }

    #[test]
    fn upsert_replaces_only_the_option_line() {
        let text = "# Ringmaster\n# font_size = 10\nfont_size = 14\ntheme = \"ring\"\n\n[colors]\nfont_size = 1\n";
        let out = upsert(text, "font_size", "16");
        assert_eq!(
            out,
            "# Ringmaster\n# font_size = 10\nfont_size = 16\ntheme = \"ring\"\n\n[colors]\nfont_size = 1\n"
        );
        // A missing option goes before the first table.
        let out = upsert(text, "sidebar", "false");
        assert!(
            out.contains("theme = \"ring\"\n\nsidebar = false\n[colors]"),
            "{out}"
        );
        assert_eq!(upsert("", "core", "true"), "core = true\n");
    }

    #[test]
    fn reset_takes_out_settings_only() {
        let text = "theme = \"nord\"\nfont_size = 20\nmachines = [\"amiko\"]\nshell = \"zsh\"\n# theme = \"x\"\nkeybind = [\"super+k=clear_screen\"]\ntab_bar_status = \"time\"\n[colors]\nbackground = \"#000000\"\n";
        let out = remove_keys(text, &reset_keys());
        assert_eq!(
            out,
            "machines = [\"amiko\"]\nshell = \"zsh\"\n# theme = \"x\"\nkeybind = [\"super+k=clear_screen\"]\n[colors]\nbackground = \"#000000\"\n"
        );
    }

    #[test]
    fn status_rows_toggle_words_of_tab_bar_status() {
        assert_eq!(status_toggle("zoom space time", "space"), "zoom time");
        assert_eq!(status_toggle("zoom time", "space"), "zoom space time");
        assert_eq!(status_toggle("time:%H:%M", "time"), "");
        assert_eq!(status_toggle("time:%H:%M", "zoom"), "zoom time:%H:%M");
        assert_eq!(
            status_toggle("zoom space time", "resources"),
            "zoom space resources time"
        );
        assert_eq!(status_toggle("time hello", "host"), "time hello host");
        assert_eq!(status_toggle("", "command"), "command");
        assert!(status_has("zoom time:%R", "time"));
        assert!(!status_has("timer", "time"));
        let cfg = Config::default();
        let it = item("status:host", "", "", Kind::Bool);
        assert_eq!(current(&cfg, "status:host"), "off");
        assert_eq!(
            change(&cfg, &it, 1),
            (
                "tab_bar_status",
                "\"zoom space awake time host\"".to_string()
            )
        );
    }

    #[test]
    fn a_wrong_prefix_is_refused() {
        assert_eq!(typed("branch_prefix", "haos/").unwrap(), "\"haos/\"");
        assert_eq!(typed("branch_prefix", "").unwrap(), "\"\"");
        let e = typed("branch_prefix", "my work/").unwrap_err();
        assert!(e.ends_with("it has a space in it"), "{e}");
    }

    #[test]
    fn tool_rows_toggle_words_of_sidebar_tools() {
        let mut cfg = Config::default();
        let it = item("tool:spending", "", "", Kind::Bool);
        assert_eq!(current(&cfg, it.key), "on");
        cfg.sidebar_tools = "helpers extensions".into();
        assert_eq!(current(&cfg, it.key), "off");
        let want = "\"helpers spending extensions\"".to_string();
        assert_eq!(change(&cfg, &it, 1), ("sidebar_tools", want));
        assert!(reset_keys().contains(&"sidebar_tools"));
        assert!(reset_keys().iter().all(|k| !k.contains(':')));
        let all = sections(Vec::new(), Vec::new(), Vec::new());
        let (section, first) = tools_at(&all).unwrap();
        assert_eq!(all[section].title, "Layout");
        assert_eq!(all[section].items[first].key, "tool:schedules");
        let last = all[section].items.last().map(|i| i.key);
        assert_eq!(last, Some("tool:extensions"));
    }

    #[test]
    fn the_wheel_moves_a_long_list() {
        // Room for 5 of 12 rows.
        assert_eq!(wheel((0, 0), 5, 12, 1), (1, 1));
        assert_eq!(wheel((1, 3), 5, 12, 1), (2, 3), "selected and in view");
        assert_eq!(wheel((2, 3), 5, 12, 99), (7, 7));
        assert_eq!(wheel((7, 11), 5, 12, -99), (0, 4));
        assert_eq!(wheel((0, 2), 5, 3, 1), (0, 2), "all of it shows");
        assert_eq!(wheel((0, 0), 0, 0, 1), (0, 0));
        // Keys and clicks move the list only as far as they must.
        assert_eq!(top_row(3, 5, 5), 3);
        assert_eq!(top_row(3, 8, 5), 4);
        assert_eq!(top_row(3, 1, 5), 1);
        assert_eq!(top_row(9, 0, 5), 0);
    }

    #[test]
    fn steps_values() {
        assert_eq!(step(&Kind::Bool, "on", 1), "false");
        assert_eq!(step(&Kind::Bool, "off", -1), "true");
        let c = choice(&["a", "b", "c"]);
        assert_eq!(step(&c, "c", 1), "\"a\"");
        assert_eq!(step(&c, "a", -1), "\"c\"");
        assert_eq!(step(&c, "zzz", 1), "\"b\"");
        let n = Kind::Number {
            step: 0.05,
            min: 0.2,
            max: 1.0,
        };
        assert_eq!(step(&n, "0.95", 1), "1");
        assert_eq!(step(&n, "1", 1), "1");
        assert_eq!(step(&n, "0.3", -1), "0.25");
        let i = Kind::Number {
            step: 1.0,
            min: 6.0,
            max: 48.0,
        };
        assert_eq!(step(&i, "14", 1), "15");
    }

    #[test]
    fn every_option_has_a_current_value_and_is_valid_toml() {
        let cfg = Config::default();
        for s in sections(
            vec!["ringmaster".into()],
            vec!["JetBrains Mono".into()],
            vec!["Glass".into()],
        ) {
            for it in s.items {
                let now = current(&cfg, it.key);
                if !matches!(it.kind, Kind::Choice(_) | Kind::Text(_)) {
                    assert!(!now.is_empty(), "{} has no value", it.key);
                }
                let (key, v) = change(&cfg, &it, 1);
                let text = upsert("", key, &v);
                let parsed: Result<Config, _> = toml::from_str(&text);
                assert!(parsed.is_ok(), "{}: {text} -> {parsed:?}", it.key);
            }
        }
    }
}
