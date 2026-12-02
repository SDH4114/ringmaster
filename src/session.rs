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
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSpace {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Box<SavedSplit>>,
}

/// A saved pane: its folder and, with the core, its terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub cwd: String,
    pub terminal: Option<String>,
    pub history: Option<String>,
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
            })),
            b: Box::new(Tree::Leaf(Leaf {
                cwd: "/Users/x/my dir".into(),
                terminal: None,
                history: None,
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
                    },
                    SavedTab {
                        title: None,
                        layout: SavedNode::from_tree(&Tree::Leaf(Leaf {
                            cwd: "/".into(),
                            terminal: None,
                            history: None,
                        })),
                        focused: 0,
                        space: 1,
                        empty: true,
                    },
                ],
                selected: 1,
                space: None,
                spaces: vec![
                    SavedSpace {
                        name: Some("api".into()),
                        parent: None,
                        machine: Some("vps".into()),
                        preset: Some("work".into()),
                        dir: None,
                    },
                    SavedSpace {
                        dir: Some("/Users/x/proj".into()),
                        ..SavedSpace::default()
                    },
                ],
            }],
        };
        let text = toml::to_string(&s).unwrap();
        let back: Session = toml::from_str(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.windows[0].tabs[0].layout.to_tree(), tree);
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
            }],
        })
        .unwrap();
        assert!(take().is_some());
        assert!(take().is_none(), "taken sessions are gone");
        let _ = std::fs::remove_dir_all(dir);
        unsafe { std::env::remove_var("RING_STATE_DIR") };
    }
}
