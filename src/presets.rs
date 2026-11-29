//! Space presets: `~/.config/silk/spaces/<name>.toml` describes a space
//! that opens in a folder with set tabs, splits and programs.
//!
//! ```toml
//! name = "silk"              # optional, else the file name
//! dir = "~/giti/spidey"
//! open_on_launch = false     # open it when Silk starts
//!
//! [[tabs]]
//! title = "agents"           # optional
//! split = "right"            # how its panes are placed: right or down
//! panes = ["claude", "codex"]
//!
//! [[tabs]]
//! panes = [""]               # "" = a plain shell
//! ```
//!
//! A pane's command is typed into its shell, so the pane stays a shell
//! after the program exits.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[serde(default)]
    pub name: String,
    pub dir: String,
    #[serde(default)]
    pub open_on_launch: bool,
    #[serde(default = "one_shell")]
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "right")]
    pub split: String,
    #[serde(default = "shell")]
    pub panes: Vec<String>,
}

fn one_shell() -> Vec<Tab> {
    vec![Tab {
        title: None,
        split: right(),
        panes: shell(),
    }]
}

fn right() -> String {
    "right".into()
}

fn shell() -> Vec<String> {
    vec![String::new()]
}

impl Preset {
    /// The folder with `~` expanded.
    pub fn folder(&self) -> PathBuf {
        crate::worktree::expand(&self.dir)
    }
}

/// Parses a preset file; `stem` names it when it has no `name`.
pub fn parse(text: &str, stem: &str) -> Result<Preset, String> {
    let mut p: Preset = toml::from_str(text).map_err(|e| e.to_string())?;
    if p.name.trim().is_empty() {
        p.name = stem.to_string();
    }
    if p.tabs.is_empty() {
        p.tabs = one_shell();
    }
    for (i, t) in p.tabs.iter_mut().enumerate() {
        if !matches!(t.split.as_str(), "right" | "down") {
            return Err(format!("tab {}: split must be right or down", i + 1));
        }
        if t.panes.is_empty() {
            t.panes = shell();
        }
    }
    Ok(p)
}

pub fn dir() -> PathBuf {
    crate::config::config_dir().join("spaces")
}

/// Every preset in `folder` by name, and the broken ones with their error.
pub fn list_in(folder: &Path) -> (Vec<Preset>, Vec<(PathBuf, String)>) {
    let mut ok = Vec::new();
    let mut broken = Vec::new();
    let Ok(read) = std::fs::read_dir(folder) else {
        return (ok, broken);
    };
    let mut files: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    for path in files {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| parse(&t, &stem))
        {
            Ok(p) => ok.push(p),
            Err(e) => broken.push((path, e)),
        }
    }
    (ok, broken)
}

pub fn list() -> (Vec<Preset>, Vec<(PathBuf, String)>) {
    list_in(&dir())
}

pub fn find(name: &str) -> Option<Preset> {
    list().0.into_iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_defaults() {
        let p = parse(
            "dir = \"~/x\"\n[[tabs]]\npanes = [\"claude\", \"codex\"]\n[[tabs]]\nsplit = \"down\"\n",
            "work",
        )
        .unwrap();
        assert_eq!(p.name, "work", "file name when no name");
        assert!(!p.open_on_launch);
        assert_eq!(p.tabs[0].panes, ["claude", "codex"]);
        assert_eq!(p.tabs[0].split, "right");
        assert_eq!(p.tabs[1].panes, [""], "a tab without panes is one shell");
        assert!(p.folder().ends_with("x"));
        let bare = parse("dir = \"/tmp\"\n", "b").unwrap();
        assert_eq!(bare.tabs.len(), 1, "no tabs = one shell");
    }

    #[test]
    fn rejects_bad_files() {
        assert!(parse("name = \"x\"\n", "x").is_err(), "dir is required");
        assert!(parse("dir = \"/\"\n[[tabs]]\nsplit = \"left\"\n", "x").is_err());
        assert!(
            parse("dir = \"/\"\ncolor = 1\n", "x").is_err(),
            "unknown key"
        );
    }

    #[test]
    fn lists_a_folder() {
        let d = std::env::temp_dir().join(format!("silk-presets-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("b.toml"), "dir = \"/tmp\"\n").unwrap();
        std::fs::write(d.join("a.toml"), "name = \"Alpha\"\ndir = \"/tmp\"\n").unwrap();
        std::fs::write(d.join("bad.toml"), "nope").unwrap();
        std::fs::write(d.join("notes.txt"), "ignored").unwrap();
        let (ok, broken) = list_in(&d);
        let names: Vec<&str> = ok.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "b"]);
        assert_eq!(broken.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }
}
