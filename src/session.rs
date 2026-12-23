//! Window restore after relaunch (Ghostty's window-save-state): on quit,
//! windows, their tabs, splits and each shell's folder are written to
//! `session.toml`; the next launch opens them again. Scrollback and
//! running programs are not restored, only fresh shells in those folders.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::engine::layout::Tree;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub windows: Vec<SavedWindow>,
}

/// One window: its spaces and their tabs (older files: one space, whose
/// name is `space`).
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    /// Logical position and inner size.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub tabs: Vec<SavedTab>,
    #[serde(default)]
    pub selected: usize,
    /// The space's name, if the user gave one (files before spaces lived
    /// inside a window; read only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// Spaces in sidebar order; tabs point at them by index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SavedSpace>,
    /// The display it was on (its name), so it comes back there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// Zoomed (the green button); x/y/width/height are then the frame it
    /// had before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fullscreen: bool,
}

/// A rectangle in logical points (macOS global coordinates).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// Where a saved window goes among the displays there are now (name and
/// frame each; the main display first): on its own display if it is still
/// connected, else on the one under its center, else on the main one;
/// moved and shrunk so it lies inside that display. None without displays.
pub fn place(saved: Frame, display: Option<&str>, displays: &[(String, Frame)]) -> Option<Frame> {
    let (cx, cy) = (saved.x + saved.width / 2.0, saved.y + saved.height / 2.0);
    let target = display
        .and_then(|name| displays.iter().find(|(n, _)| n == name))
        .or_else(|| displays.iter().find(|(_, f)| f.contains(cx, cy)))
        .or_else(|| displays.first())?
        .1;
    let width = saved.width.min(target.width);
    let height = saved.height.min(target.height);
    let x = saved.x.clamp(target.x, target.x + target.width - width);
    let y = saved.y.clamp(target.y, target.y + target.height - height);
    Some(Frame {
        x,
        y,
        width,
        height,
    })
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSpace {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Index of the space it is grouped under (a worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// The SSH machine it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The space preset it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Its folder, for a space with no terminals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Folded in the sidebar.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// Its agents' notifications are muted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// Kept first in the sidebar.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// The record of its tabs while it is asleep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asleep: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    #[serde(default)]
    pub title: Option<String>,
    pub layout: SavedNode,
    /// Index of the focused pane in reading order.
    #[serde(default)]
    pub focused: usize,
    /// Index into the window's `spaces`.
    #[serde(default)]
    pub space: usize,
    /// A space's placeholder: no terminal (restored without a shell).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
    /// Panes floating over the tiles (their leaves are in `layout`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<SavedFloat>,
}

/// A floating pane: which leaf of the tab's layout (reading order) and
/// where it floats, as fractions of the tab's area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedFloat {
    pub pane: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A split tree node: a pane (`cwd`) or a split. A struct rather than an
/// enum so the TOML stays plain tables.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedNode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The core terminal it showed (`t3`): reattached if still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// Its scrollback, saved beside the session (`scrollback_restore`):
    /// a file name in `history_dir()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<String>,
    /// A chat with an agent: what `ring chat` continues it with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Box<SavedSplit>>,
}

/// A saved pane: its folder and, with the core, its terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub cwd: String,
    pub terminal: Option<String>,
    pub history: Option<String>,
    pub chat: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSplit {
    pub horizontal: bool,
    pub ratio: f32,
    pub a: SavedNode,
    pub b: SavedNode,
}

impl SavedNode {
    pub fn from_tree(tree: &Tree<Leaf>) -> SavedNode {
        match tree {
            Tree::Leaf(leaf) => SavedNode {
                cwd: Some(leaf.cwd.clone()),
                terminal: leaf.terminal.clone(),
                history: leaf.history.clone(),
                chat: leaf.chat.clone(),
                split: None,
            },
            Tree::Split {
                horizontal,
                ratio,
                a,
                b,
            } => SavedNode {
                cwd: None,
                terminal: None,
                history: None,
                chat: None,
                split: Some(Box::new(SavedSplit {
                    horizontal: *horizontal,
                    ratio: *ratio,
                    a: SavedNode::from_tree(a),
                    b: SavedNode::from_tree(b),
                })),
            },
        }
    }

    /// The tree of folders; a node with neither part is a pane in home.
    pub fn to_tree(&self) -> Tree<Leaf> {
        match &self.split {
            Some(s) => Tree::Split {
                horizontal: s.horizontal,
                ratio: s.ratio,
                a: Box::new(s.a.to_tree()),
                b: Box::new(s.b.to_tree()),
            },
            None => Tree::Leaf(Leaf {
                cwd: self.cwd.clone().unwrap_or_default(),
                terminal: self.terminal.clone(),
                history: self.history.clone(),
                chat: self.chat.clone(),
            }),
        }
    }
}

/// `~/Library/Application Support/ringmaster/session.toml`, or under
/// `$RING_STATE_DIR` (for tests).
pub fn path() -> PathBuf {
    state_dir().join("session.toml")
}

/// `~/Library/Application Support/ringmaster`, or `$RING_STATE_DIR`.
pub fn state_dir() -> PathBuf {
    std::env::var_os("RING_STATE_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|d| d.join("ringmaster")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Where saved scrollbacks go (`scrollback_restore`), one file a pane.
pub fn history_dir() -> PathBuf {
    state_dir().join("scrollback")
}

/// Saves a pane's scrollback as `<name>.vt`; returns the file name.
pub fn save_history(name: &str, bytes: &[u8]) -> Option<String> {
    let dir = history_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let file = format!("{name}.vt");
    std::fs::write(dir.join(&file), bytes).ok()?;
    Some(file)
}

/// A saved scrollback (a plain file name only: never a path).
pub fn read_history(file: &str) -> Option<Vec<u8>> {
    if file.is_empty() || file.contains('/') || file.starts_with('.') {
        return None;
    }
    std::fs::read(history_dir().join(file)).ok()
}

/// Removes every saved scrollback.
pub fn clear_history() {
    let _ = std::fs::remove_dir_all(history_dir());
}

pub fn save(session: &Session) -> Result<(), String> {
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = toml::to_string(session).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads and removes the saved session (it's written again on quit, and
/// a session that crashes Ringmaster shouldn't come back forever).
pub fn take() -> Option<Session> {
    let path = path();
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    match toml::from_str::<Session>(&text) {
        Ok(s) if !s.windows.is_empty() => Some(s),
        Ok(_) => None,
        Err(e) => {
            eprintln!("ring: {}: {e}", path.display());
            None
        }
    }
}

pub fn forget() {
    let _ = std::fs::remove_file(path());
}

/// Whether to save windows on quit, from `window_save_state`:
/// `always`, `never`, or `default` = the macOS setting "Close windows when
/// quitting an application" (System Settings > Desktop & Dock) is off.
pub fn enabled(mode: &str) -> bool {
    match mode {
        "always" => true,
        "never" => false,
        _ => std::process::Command::new("defaults")
            .args(["read", "-g", "NSQuitAlwaysKeepsWindows"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip() {
        let tree = Tree::Split {
            horizontal: true,
            ratio: 0.3,
            a: Box::new(Tree::Leaf(Leaf {
                cwd: "/tmp".into(),
                terminal: Some("t4".into()),
                history: Some("p3.vt".into()),
                chat: None,
            })),
            b: Box::new(Tree::Leaf(Leaf {
                cwd: "/Users/x/my dir".into(),
                terminal: None,
                history: None,
                chat: None,
            })),
        };
        let s = Session {
            windows: vec![SavedWindow {
                x: 10.0,
                y: 20.0,
                width: 800.0,
                height: 600.0,
                tabs: vec![
                    SavedTab {
                        title: Some("build".into()),
                        layout: SavedNode::from_tree(&tree),
                        focused: 1,
                        space: 0,
                        empty: false,
                        floating: vec![SavedFloat {
                            pane: 1,
                            x: 0.2,
                            y: 0.1,
                            w: 0.5,
                            h: 0.4,
                        }],
                    },
                    SavedTab {
                        title: None,
                        layout: SavedNode::from_tree(&Tree::Leaf(Leaf {
                            cwd: "/".into(),
                            terminal: None,
                            history: None,
                            chat: None,
                        })),
                        focused: 0,
                        space: 1,
                        empty: true,
                        floating: Vec::new(),
                    },
                ],
                selected: 1,
                space: None,
                spaces: vec![
                    SavedSpace {
                        name: Some("api".into()),
                        env: Default::default(),
                        parent: None,
                        machine: Some("vps".into()),
                        preset: Some("work".into()),
                        dir: None,
                        collapsed: true,
                        muted: true,
                        pinned: true,
                        asleep: Some("1-2-3".into()),
                    },
                    SavedSpace {
                        dir: Some("/Users/x/proj".into()),
                        ..SavedSpace::default()
                    },
                ],
                display: Some("DELL U2720Q".into()),
                maximized: true,
                fullscreen: false,
            }],
        };
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.windows[0].tabs[0].layout.to_tree(), tree);
    }

    #[test]
    fn places_windows_on_displays_there_are() {
        let f = |x, y, width, height| Frame {
            x,
            y,
            width,
            height,
        };
        let main = ("Built-in".to_string(), f(0.0, 0.0, 1512.0, 982.0));
        let side = ("DELL".to_string(), f(1512.0, -200.0, 2560.0, 1440.0));
        let both = [main.clone(), side.clone()];
        let w = f(1700.0, 100.0, 900.0, 600.0);
        // Its display is there: unchanged.
        assert_eq!(place(w, Some("DELL"), &both), Some(w));
        // The display is gone: onto the main one, inside it.
        let on_main = place(w, Some("DELL"), std::slice::from_ref(&main)).unwrap();
        assert_eq!(on_main, f(612.0, 100.0, 900.0, 600.0));
        // No name (older files): the display under its center.
        assert_eq!(place(w, None, &both), Some(w));
        // Bigger than the display: shrunk to fit.
        let big = place(
            f(-50.0, -50.0, 3000.0, 2000.0),
            None,
            std::slice::from_ref(&main),
        );
        assert_eq!(big, Some(f(0.0, 0.0, 1512.0, 982.0)));
        assert_eq!(place(w, None, &[]), None);
    }

    #[test]
    fn reads_files_from_before_spaces() {
        let old = r#"
[[windows]]
x = 1.0
y = 2.0
width = 3.0
height = 4.0
selected = 0
space = "api"
[[windows.tabs]]
layout = { cwd = "/" }
"#;
        let s: Session = toml::from_str(old).unwrap();
        assert_eq!(s.windows[0].space.as_deref(), Some("api"));
        assert!(s.windows[0].spaces.is_empty());
        assert_eq!(s.windows[0].tabs[0].space, 0);
    }

    #[test]
    fn save_and_take_once() {
        let dir = std::env::temp_dir().join(format!("ring-session-{}", std::process::id()));
        // SAFETY: only this test reads RING_STATE_DIR.
        unsafe { std::env::set_var("RING_STATE_DIR", &dir) };
        save(&Session {
            windows: vec![SavedWindow {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
                tabs: vec![],
                selected: 0,
                space: None,
                spaces: vec![],
                display: None,
                maximized: false,
                fullscreen: false,
            }],
        })
        .unwrap();
        assert!(take().is_some());
        assert!(take().is_none(), "taken sessions are gone");
        let _ = std::fs::remove_dir_all(dir);
        unsafe { std::env::remove_var("RING_STATE_DIR") };
    }
}
