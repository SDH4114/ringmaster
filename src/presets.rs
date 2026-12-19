//! Space presets: `~/.config/ringmaster/spaces/<name>.toml` describes a space
//! that opens in a folder with set tabs, splits and programs.
//!
//! ```toml
//! name = "ring"              # optional, else the file name
//! dir = "~/giti/spidey"
//! open_on_launch = false     # open it when Ringmaster starts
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

use crate::engine::layout::{Layout, PaneId, Tree};
use crate::session::SavedFloat;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[serde(default)]
    pub name: String,
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub open_on_launch: bool,
    #[serde(default = "one_shell")]
    pub tabs: Vec<Tab>,
    /// The file it was read from (not in the file).
    #[serde(skip)]
    pub file: PathBuf,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default = "right")]
    pub split: String,
    #[serde(default = "shell")]
    pub panes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<SavedFloat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launches: Vec<Launch>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    #[serde(default)]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LayoutSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Box<SplitSpec>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SplitSpec {
    pub horizontal: bool,
    pub ratio: f32,
    pub a: LayoutSpec,
    pub b: LayoutSpec,
}

pub fn capture_layout(layout: &Layout) -> (LayoutSpec, Vec<SavedFloat>) {
    fn convert(tree: Tree<PaneId>, ids: &[PaneId]) -> LayoutSpec {
        match tree {
            Tree::Leaf(id) => LayoutSpec {
                pane: Some(ids.iter().position(|p| *p == id).unwrap()),
                split: None,
            },
            Tree::Split {
                horizontal,
                ratio,
                a,
                b,
            } => LayoutSpec {
                pane: None,
                split: Some(Box::new(SplitSpec {
                    horizontal,
                    ratio,
                    a: convert(*a, ids),
                    b: convert(*b, ids),
                })),
            },
        }
    }
    let ids = layout.panes();
    let floats = layout
        .floating
        .iter()
        .map(|f| SavedFloat {
            pane: ids.iter().position(|p| *p == f.pane).unwrap(),
            x: f.x,
            y: f.y,
            w: f.w,
            h: f.h,
        })
        .collect();
    (convert(layout.tree(), &ids), floats)
}

pub fn restore_layout(
    spec: &LayoutSpec,
    floating: &[SavedFloat],
    ids: &[PaneId],
) -> Result<Layout, String> {
    fn walk(
        spec: &LayoutSpec,
        ids: &[PaneId],
        seen: &mut [bool],
        depth: usize,
    ) -> Result<Tree<PaneId>, String> {
        if depth > 64 {
            return Err("preset layout is too deep".into());
        }
        match (&spec.pane, &spec.split) {
            (Some(i), None) if *i < ids.len() && !seen[*i] => { seen[*i]=true; Ok(Tree::Leaf(ids[*i])) },
            (None, Some(s)) if s.ratio.is_finite() && (0.05..=0.95).contains(&s.ratio) => Ok(Tree::Split {
                horizontal:s.horizontal, ratio:s.ratio,
                a:Box::new(walk(&s.a,ids,seen,depth+1)?), b:Box::new(walk(&s.b,ids,seen,depth+1)?),
            }),
            _ => Err("invalid preset layout: each pane must occur exactly once, with split ratios from 0.05 to 0.95".into()),
        }
    }
    if ids.is_empty() || ids.len() > 1024 {
        return Err("invalid preset pane count".into());
    }
    let mut seen = vec![false; ids.len()];
    let tree = walk(spec, ids, &mut seen, 0)?;
    if seen.contains(&false) {
        return Err("preset layout omits panes".into());
    }
    let mut layout = Layout::from_tree(&tree);
    let mut floated = vec![false; ids.len()];
    for f in floating {
        if f.pane >= ids.len()
            || floated[f.pane]
            || ![f.x, f.y, f.w, f.h].iter().all(|v| v.is_finite())
            || f.x < 0.0
            || f.y < 0.0
            || f.w < 0.15
            || f.h < 0.15
            || f.x + f.w > 1.001
            || f.y + f.h > 1.001
        {
            return Err("invalid floating pane in preset".into());
        }
        floated[f.pane] = true;
        if !layout.float_at(ids[f.pane], f.x, f.y, f.w, f.h) {
            return Err("preset must retain a tiled pane".into());
        }
    }
    Ok(layout)
}

fn one_shell() -> Vec<Tab> {
    vec![Tab {
        title: None,
        split: right(),
        panes: shell(),
        ..Tab::default()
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
        if !t.launches.is_empty() && t.launches.len() != t.panes.len() {
            return Err(format!("tab {}: launches must match panes", i + 1));
        }
        if let Some(spec) = &t.layout {
            let ids: Vec<PaneId> = (0..t.panes.len() as u64).collect();
            restore_layout(spec, &t.floating, &ids)?;
        } else if !t.floating.is_empty() {
            return Err("floating preset panes require a layout".into());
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
            Ok(mut p) => {
                p.file = path;
                ok.push(p);
            }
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

/// Writes `preset` to `folder/<slug of its name>.toml` (a new name gets a
/// new file; the same name overwrites its own). Returns the file.
pub fn save_in(folder: &Path, preset: &Preset) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let file = list_in(folder)
        .0
        .into_iter()
        .find(|p| p.name == preset.name)
        .map(|p| p.file)
        .unwrap_or_else(|| folder.join(format!("{}.toml", crate::worktree::slug(&preset.name))));
    let text = format!(
        "# Space preset (Ringmaster). Open it from the + menu or open_space:{}\n{}",
        preset.name,
        toml::to_string(preset).map_err(|e| e.to_string())?
    );
    std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

pub fn save(preset: &Preset) -> Result<PathBuf, String> {
    save_in(&dir(), preset)
}

/// Turns `open_on_launch` on or off in preset `name`'s file.
pub fn set_open_on_launch(name: &str, on: bool) -> Result<(), String> {
    let mut p = find(name).ok_or_else(|| format!("no space preset {name}"))?;
    p.open_on_launch = on;
    save(&p).map(|_| ())
}

/// Deletes preset `name`'s file.
pub fn delete(name: &str) -> Result<(), String> {
    let p = find(name).ok_or_else(|| format!("no space preset {name}"))?;
    std::fs::remove_file(&p.file).map_err(|e| format!("{}: {e}", p.file.display()))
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
    fn preserves_nested_layout_and_rejects_duplicate_leaves() {
        use crate::engine::layout::{Layout, Tree};
        let tree = Tree::Split {
            horizontal: false,
            ratio: 0.3,
            a: Box::new(Tree::Leaf(10)),
            b: Box::new(Tree::Split {
                horizontal: true,
                ratio: 0.7,
                a: Box::new(Tree::Leaf(20)),
                b: Box::new(Tree::Leaf(30)),
            }),
        };
        let layout = Layout::from_tree(&tree);
        let (spec, floats) = capture_layout(&layout);
        assert_eq!(
            restore_layout(&spec, &floats, &[10, 20, 30])
                .unwrap()
                .tree(),
            tree
        );
        assert!(restore_layout(&spec, &floats, &[10, 20]).is_err());
        let mut p = parse("dir = '/tmp'\n[[tabs]]\npanes = ['a', 'b', 'c']\n", "x").unwrap();
        p.tabs[0].layout = Some(spec);
        let text = toml::to_string(&p).unwrap();
        assert_eq!(parse(&text, "x").unwrap().tabs, p.tabs);
        let bad = text.replace("pane = 1", "pane = 0");
        assert!(parse(&bad, "x").is_err());
    }

    #[test]
    fn floating_geometry_and_launch_metadata_round_trip() {
        use crate::engine::layout::{Direction, Rect};
        let mut layout = Layout::new(10);
        layout.split(10, 20, Direction::Right);
        layout.split(20, 30, Direction::Down);
        assert!(layout.float_at(30, 0.2, 0.3, 0.4, 0.5));
        let (spec, floats) = capture_layout(&layout);
        let restored = restore_layout(&spec, &floats, &[10, 20, 30]).unwrap();
        assert_eq!(restored.tree(), layout.tree());
        assert_eq!(restored.floating, layout.floating);
        let area = Rect {
            x: 0,
            y: 0,
            w: 1000,
            h: 800,
        };
        assert_eq!(restored.rects(area), layout.rects(area));
        let mut p = parse(
            "dir = '/tmp'\n[[tabs]]\npanes = ['agent --model x', '', '']\n",
            "x",
        )
        .unwrap();
        p.machine = Some("server".into());
        p.env.insert("PROJECT".into(), "value".into());
        p.tabs[0].layout = Some(spec.clone());
        p.tabs[0].floating = floats.clone();
        p.tabs[0].launches = vec![
            Launch {
                command: "agent --model x".into(),
                cwd: Some("/tmp/src".into()),
                env: BTreeMap::from([("MODEL".into(), "x".into())]),
            },
            Launch::default(),
            Launch::default(),
        ];
        let back = parse(&toml::to_string(&p).unwrap(), "x").unwrap();
        assert_eq!(back, p);
        let mut bad = floats.clone();
        bad[0].w = f32::NAN;
        assert!(restore_layout(&spec, &bad, &[10, 20, 30]).is_err());
        let mut bad_spec = spec;
        bad_spec.split.as_mut().unwrap().ratio = 0.0;
        assert!(restore_layout(&bad_spec, &floats, &[10, 20, 30]).is_err());
    }

    #[test]
    fn lists_a_folder() {
        let d = std::env::temp_dir().join(format!("ring-presets-{}", std::process::id()));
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

    #[test]
    fn saves_and_reads_back() {
        let d = std::env::temp_dir().join(format!("ring-presave-{}", std::process::id()));
        let p = Preset {
            name: "My Work".into(),
            dir: "/tmp".into(),
            machine: None,
            env: BTreeMap::new(),
            open_on_launch: true,
            tabs: vec![
                Tab {
                    title: Some("agents".into()),
                    split: "down".into(),
                    panes: vec!["claude".into(), "".into()],
                    ..Tab::default()
                },
                Tab {
                    title: None,
                    split: "right".into(),
                    panes: vec!["".into()],
                    ..Tab::default()
                },
            ],
            file: PathBuf::new(),
        };
        let file = save_in(&d, &p).unwrap();
        assert_eq!(file, d.join("My-Work.toml"));
        let (back, broken) = list_in(&d);
        assert!(broken.is_empty(), "{broken:?}");
        assert_eq!(back[0].tabs, p.tabs);
        assert_eq!(back[0].name, "My Work");
        assert!(back[0].open_on_launch);
        // Saving the same name again overwrites its own file.
        let again = save_in(
            &d,
            &Preset {
                open_on_launch: false,
                ..back[0].clone()
            },
        )
        .unwrap();
        assert_eq!(again, file);
        assert_eq!(list_in(&d).0.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }
}
