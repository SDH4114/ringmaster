//! Where the interface blocks sit: the sidebar, the usage bar and the
//! Files and Changes panels each dock to an edge of the window or float over
//! the panes, and the user moves them by dragging. `arrange` cuts the
//! window into the blocks, the tab row and the pane area; `drop_place`
//! says where a dragged block lands. `ui.toml` beside session.toml keeps
//! the places (and the pinned agents). Pure, tested.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    Sidebar,
    Usage,
    Files,
    Changes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// A floating block's place as fractions of the window (so it keeps its
/// place when the window changes size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frac {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Edge(Edge),
    Float(Frac),
}

impl Block {
    pub const ALL: [Block; 4] = [Block::Sidebar, Block::Usage, Block::Files, Block::Changes];

    /// The edges it can dock to: the lists (sidebar, Files, Changes) any
    /// edge; the usage bar is a row, so the top or the bottom.
    pub fn edges(self) -> &'static [Edge] {
        match self {
            Block::Usage => &[Edge::Top, Edge::Bottom],
            _ => &[Edge::Left, Edge::Right, Edge::Top, Edge::Bottom],
        }
    }

    pub fn default_place(self) -> Place {
        Place::Edge(match self {
            Block::Sidebar => Edge::Left,
            Block::Usage => Edge::Bottom,
            Block::Files | Block::Changes => Edge::Right,
        })
    }

    /// Its index in `ALL`.
    pub fn index(self) -> usize {
        Block::ALL.iter().position(|b| *b == self).unwrap_or(0)
    }

    fn key(self) -> &'static str {
        match self {
            Block::Sidebar => "sidebar",
            Block::Usage => "usage",
            Block::Files => "files",
            Block::Changes => "changes",
        }
    }

    /// The name people read (drag ghost, menus).
    pub fn title(self) -> &'static str {
        match self {
            Block::Sidebar => "Sidebar",
            Block::Usage => "Usage",
            Block::Files => "Files",
            Block::Changes => "Changes",
        }
    }
}

impl Edge {
    fn key(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }

    fn parse(s: &str) -> Option<Edge> {
        Some(match s {
            "left" => Edge::Left,
            "right" => Edge::Right,
            "top" => Edge::Top,
            "bottom" => Edge::Bottom,
            _ => return None,
        })
    }

    pub fn vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

impl Frac {
    /// Its rectangle in `win`: at least `min`, inside the window.
    pub fn rect(&self, win: Rect, min: (usize, usize)) -> Rect {
        let w = ((self.w.clamp(0.0, 1.0) * win.w as f32).round() as usize)
            .max(min.0)
            .min(win.w);
        let h = ((self.h.clamp(0.0, 1.0) * win.h as f32).round() as usize)
            .max(min.1)
            .min(win.h);
        let x = ((self.x * win.w as f32).round().max(0.0) as usize).min(win.w - w);
        let y = ((self.y * win.h as f32).round().max(0.0) as usize).min(win.h - h);
        Rect {
            x: win.x + x,
            y: win.y + y,
            w,
            h,
        }
    }

    /// The fractions of a rectangle in `win`.
    pub fn of(r: Rect, win: Rect) -> Frac {
        let (ww, wh) = (win.w.max(1) as f32, win.h.max(1) as f32);
        Frac {
            x: r.x.saturating_sub(win.x) as f32 / ww,
            y: r.y.saturating_sub(win.y) as f32 / wh,
            w: r.w as f32 / ww,
            h: r.h as f32 / wh,
        }
    }
}

/// What a block asks for: its place and size when docked.
#[derive(Clone, Copy, Debug)]
pub struct Want {
    pub block: Block,
    pub place: Place,
    /// Width at the left or right edge.
    pub across: usize,
    /// Height at the top or bottom edge (and a floating usage bar's).
    pub along: usize,
    /// Smallest floating size.
    pub min: (usize, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arranged {
    /// Every block's rectangle (docked and floating).
    pub blocks: Vec<(Block, Rect)>,
    /// The tab row (above the panes, under docked blocks at the top).
    pub tabs: Option<Rect>,
    /// What is left for the panes.
    pub area: Rect,
}

impl Arranged {
    pub fn rect(&self, b: Block) -> Option<Rect> {
        self.blocks.iter().find(|(x, _)| *x == b).map(|(_, r)| *r)
    }
}

/// Cuts the window: docked blocks in a fixed order (sidebar outermost,
/// then the usage bar, the tab row, Files, Changes), each from the edge
/// of what is left and at most half of it (two at one edge sit side by
/// side); floating blocks take nothing.
pub fn arrange(win: Rect, wants: &[Want], tab_h: usize) -> Arranged {
    let mut left = win;
    let mut blocks = Vec::new();
    let cut = |left: &mut Rect, edge: Edge, size: usize| -> Rect {
        let size = if edge.vertical() {
            size.min(left.w / 2)
        } else {
            size.min(left.h / 2)
        };
        let r = match edge {
            Edge::Left => Rect { w: size, ..*left },
            Edge::Right => Rect {
                x: left.x + left.w - size,
                w: size,
                ..*left
            },
            Edge::Top => Rect { h: size, ..*left },
            Edge::Bottom => Rect {
                y: left.y + left.h - size,
                h: size,
                ..*left
            },
        };
        match edge {
            Edge::Left => {
                left.x += size;
                left.w -= size;
            }
            Edge::Right => left.w -= size,
            Edge::Top => {
                left.y += size;
                left.h -= size;
            }
            Edge::Bottom => left.h -= size,
        }
        r
    };
    let want = |b: Block| wants.iter().find(|w| w.block == b);
    let mut tabs = None;
    for step in [
        Some(Block::Sidebar),
        Some(Block::Usage),
        None,
        Some(Block::Files),
        Some(Block::Changes),
    ] {
        let Some(b) = step else {
            if tab_h > 0 {
                tabs = Some(cut(&mut left, Edge::Top, tab_h));
            }
            continue;
        };
        let Some(w) = want(b) else { continue };
        if let Place::Edge(e) = w.place {
            let size = if e.vertical() { w.across } else { w.along };
            if size > 0 {
                blocks.push((b, cut(&mut left, e, size)));
            }
        }
    }
    for w in wants {
        if let Place::Float(mut f) = w.place {
            let mut min = w.min;
            if w.block == Block::Usage {
                // A row: its height is fixed.
                f.h = 0.0;
                min.1 = w.along;
            }
            blocks.push((w.block, f.rect(win, min)));
        }
    }
    Arranged {
        blocks,
        tabs,
        area: left,
    }
}

/// Where a dragged block lands with the mouse at `at`: an edge it may
/// dock to when the mouse is within `zone` of it, else floating at
/// `ghost` (its rectangle following the mouse).
pub fn drop_place(block: Block, win: Rect, at: (f64, f64), ghost: Rect, zone: f64) -> Place {
    let (x, y) = at;
    let dist = |e: Edge| match e {
        Edge::Left => x - win.x as f64,
        Edge::Right => (win.x + win.w) as f64 - x,
        Edge::Top => y - win.y as f64,
        Edge::Bottom => (win.y + win.h) as f64 - y,
    };
    let near = block
        .edges()
        .iter()
        .map(|e| (dist(*e), *e))
        .filter(|(d, _)| *d <= zone)
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match near {
        Some((_, e)) => Place::Edge(e),
        None => Place::Float(Frac::of(ghost, win)),
    }
}

/// What the user arranged by dragging (`ui.toml`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<SavedPlace>,
    /// Agents kept at the top of the sidebar, in order: core terminal ids
    /// (`t5`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<String>,
    /// Lists open in new windows and after a relaunch ("files",
    /// "changes").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
    /// Terminal mode (just the terminal, like Ghostty) is on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal_mode: bool,
    /// The sidebar's Tools are folded away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tools_folded: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedPlace {
    pub block: String,
    /// left, right, top, bottom or float.
    pub at: String,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub w: f32,
    #[serde(default)]
    pub h: f32,
}

impl Saved {
    /// A block's saved place, else its default (also for an edge it can't
    /// dock to, from a hand-edited file).
    pub fn place(&self, b: Block) -> Place {
        let find = |key: &str| self.places.iter().find(|p| p.block == key);
        // Files and Changes were one "panel" before: its place is theirs
        // until they are moved.
        let legacy = || find("panel").filter(|_| matches!(b, Block::Files | Block::Changes));
        let Some(s) = find(b.key()).or_else(legacy) else {
            return b.default_place();
        };
        if s.at == "float" {
            return Place::Float(Frac {
                x: s.x,
                y: s.y,
                w: s.w,
                h: s.h,
            });
        }
        match Edge::parse(&s.at) {
            Some(e) if b.edges().contains(&e) => Place::Edge(e),
            _ => b.default_place(),
        }
    }

    /// Whether block `b` (a list) was left open.
    pub fn is_open(&self, b: Block) -> bool {
        self.open.iter().any(|k| k == b.key())
    }

    pub fn set_open(&mut self, b: Block, open: bool) {
        self.open.retain(|k| k != b.key());
        if open {
            self.open.push(b.key().into());
        }
    }

    pub fn set_place(&mut self, b: Block, place: Place) {
        // The old shared panel's place goes to both lists first.
        if let Some(i) = self.places.iter().position(|p| p.block == "panel") {
            let old = self.places.remove(i);
            for key in ["files", "changes"] {
                if !self.places.iter().any(|p| p.block == key) {
                    self.places.push(SavedPlace {
                        block: key.into(),
                        ..old.clone()
                    });
                }
            }
        }
        self.places.retain(|p| p.block != b.key());
        let (at, f) = match place {
            Place::Edge(e) => (
                e.key().to_string(),
                Frac {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                },
            ),
            Place::Float(f) => ("float".to_string(), f),
        };
        if place != b.default_place() {
            self.places.push(SavedPlace {
                block: b.key().into(),
                at,
                x: f.x,
                y: f.y,
                w: f.w,
                h: f.h,
            });
        }
    }
}

pub fn path() -> PathBuf {
    crate::session::state_dir().join("ui.toml")
}

pub fn load(path: &Path) -> Saved {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(path: &Path, saved: &Saved) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = toml::to_string(saved).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Rect = Rect {
        x: 0,
        y: 0,
        w: 1000,
        h: 600,
    };

    fn want(block: Block, place: Place) -> Want {
        Want {
            block,
            place,
            across: 200,
            along: 40,
            min: (100, 40),
        }
    }

    #[test]
    fn default_places_match_the_old_layout() {
        // Sidebar full height at the left, usage bar under the rest, tab
        // row above the panes and the panel, panel at the right.
        // (One list open, like the old single panel.)
        let wants: Vec<Want> = [Block::Sidebar, Block::Usage, Block::Files]
            .iter()
            .map(|b| want(*b, b.default_place()))
            .collect();
        let a = arrange(WIN, &wants, 30);
        assert_eq!(
            a.rect(Block::Sidebar),
            Some(Rect {
                x: 0,
                y: 0,
                w: 200,
                h: 600
            })
        );
        assert_eq!(
            a.rect(Block::Usage),
            Some(Rect {
                x: 200,
                y: 560,
                w: 800,
                h: 40
            })
        );
        assert_eq!(
            a.tabs,
            Some(Rect {
                x: 200,
                y: 0,
                w: 800,
                h: 30
            })
        );
        assert_eq!(
            a.rect(Block::Files),
            Some(Rect {
                x: 800,
                y: 30,
                w: 200,
                h: 530
            })
        );
        assert_eq!(
            a.area,
            Rect {
                x: 200,
                y: 30,
                w: 600,
                h: 530
            }
        );
    }

    #[test]
    fn blocks_on_other_edges_and_floating() {
        let float = Frac {
            x: 0.5,
            y: 0.5,
            w: 0.3,
            h: 0.9,
        };
        let wants = [
            want(Block::Sidebar, Place::Edge(Edge::Right)),
            want(Block::Usage, Place::Edge(Edge::Top)),
            want(Block::Files, Place::Float(float)),
        ];
        let a = arrange(WIN, &wants, 30);
        assert_eq!(
            a.rect(Block::Sidebar),
            Some(Rect {
                x: 800,
                y: 0,
                w: 200,
                h: 600
            })
        );
        assert_eq!(
            a.rect(Block::Usage),
            Some(Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 40
            })
        );
        assert_eq!(
            a.tabs,
            Some(Rect {
                x: 0,
                y: 40,
                w: 800,
                h: 30
            })
        );
        // Floating: takes nothing from the panes, kept inside the window.
        assert_eq!(
            a.area,
            Rect {
                x: 0,
                y: 70,
                w: 800,
                h: 530
            }
        );
        assert_eq!(
            a.rect(Block::Files),
            Some(Rect {
                x: 500,
                y: 60,
                w: 300,
                h: 540
            })
        );
    }

    #[test]
    fn a_floating_usage_bar_keeps_its_height_and_docked_blocks_take_at_most_half() {
        let wants = [
            Want {
                across: 900,
                ..want(Block::Sidebar, Place::Edge(Edge::Left))
            },
            want(
                Block::Usage,
                Place::Float(Frac {
                    x: 0.1,
                    y: 0.99,
                    w: 0.5,
                    h: 0.5,
                }),
            ),
        ];
        let a = arrange(WIN, &wants, 0);
        assert_eq!(a.rect(Block::Sidebar).unwrap().w, 500);
        let u = a.rect(Block::Usage).unwrap();
        assert_eq!((u.y, u.h), (560, 40));
        assert_eq!(a.tabs, None);
    }

    #[test]
    fn drops_dock_near_an_allowed_edge_else_float() {
        let ghost = Rect {
            x: 300,
            y: 200,
            w: 200,
            h: 100,
        };
        let at = |x, y| drop_place(Block::Sidebar, WIN, (x, y), ghost, 50.0);
        assert_eq!(at(10.0, 300.0), Place::Edge(Edge::Left));
        assert_eq!(at(980.0, 300.0), Place::Edge(Edge::Right));
        // The sidebar docks at the top and bottom too.
        assert_eq!(at(500.0, 5.0), Place::Edge(Edge::Top));
        assert_eq!(at(500.0, 590.0), Place::Edge(Edge::Bottom));
        // The usage bar never docks at a side.
        assert!(matches!(
            drop_place(Block::Usage, WIN, (10.0, 300.0), ghost, 50.0),
            Place::Float(_)
        ));
        assert_eq!(
            drop_place(Block::Usage, WIN, (500.0, 5.0), ghost, 50.0),
            Place::Edge(Edge::Top)
        );
        let Place::Float(f) = at(400.0, 300.0) else {
            panic!("floats")
        };
        assert_eq!(f.rect(WIN, (0, 0)), ghost);
    }

    #[test]
    fn saved_places_round_trip() {
        let mut s = Saved::default();
        assert_eq!(s.place(Block::Files), Block::Files.default_place());
        s.set_place(Block::Files, Place::Edge(Edge::Bottom));
        let f = Frac {
            x: 0.25,
            y: 0.5,
            w: 0.25,
            h: 0.5,
        };
        s.set_place(Block::Sidebar, Place::Float(f));
        s.pinned = vec!["t3".into()];
        s.set_open(Block::Changes, true);
        s.set_open(Block::Files, true);
        s.set_open(Block::Files, false);
        let back: Saved = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert!(back.is_open(Block::Changes) && !back.is_open(Block::Files));
        assert_eq!(back.place(Block::Files), Place::Edge(Edge::Bottom));
        assert_eq!(back.place(Block::Sidebar), Place::Float(f));
        assert_eq!(back.pinned, ["t3"]);
        // Back to the default: nothing kept.
        s.set_place(Block::Files, Block::Files.default_place());
        s.set_place(Block::Sidebar, Block::Sidebar.default_place());
        assert!(s.places.is_empty());
        // An edge the block can't use falls back to its default.
        let odd: Saved = toml::from_str("[[places]]\nblock = \"usage\"\nat = \"left\"\n").unwrap();
        assert_eq!(odd.place(Block::Usage), Block::Usage.default_place());
    }

    #[test]
    fn terminal_mode_is_kept_and_off_by_default() {
        // Old ui.toml files have no such key: off.
        let old: Saved = toml::from_str("pinned = [\"t1\"]\n").unwrap();
        assert!(!old.terminal_mode);
        // Off writes nothing (old versions read the file unchanged).
        assert!(
            !toml::to_string(&Saved::default())
                .unwrap()
                .contains("terminal_mode")
        );
        let on = Saved {
            terminal_mode: true,
            ..Saved::default()
        };
        let text = toml::to_string(&on).unwrap();
        assert!(text.contains("terminal_mode = true"), "{text}");
        let back: Saved = toml::from_str(&text).unwrap();
        assert!(back.terminal_mode);
    }

    #[test]
    fn folded_tools_are_kept_and_open_by_default() {
        let old: Saved = toml::from_str("pinned = [\"t1\"]\n").unwrap();
        assert!(!old.tools_folded);
        let folded = Saved {
            tools_folded: true,
            ..old.clone()
        };
        let text = toml::to_string(&folded).unwrap();
        assert_eq!(toml::from_str::<Saved>(&text).unwrap(), folded);
        assert!(!toml::to_string(&old).unwrap().contains("tools"));
    }

    #[test]
    fn files_and_changes_are_separate_blocks() {
        // Both open at the right: side by side, Changes nearer the panes.
        let wants = [
            want(Block::Files, Place::Edge(Edge::Right)),
            want(Block::Changes, Place::Edge(Edge::Right)),
            want(Block::Sidebar, Place::Edge(Edge::Top)),
        ];
        let a = arrange(WIN, &wants, 0);
        assert_eq!(a.rect(Block::Files).unwrap().x, 800);
        assert_eq!(a.rect(Block::Changes).unwrap().x, 600);
        // The sidebar across the top, its height from `along`.
        assert_eq!(
            a.rect(Block::Sidebar),
            Some(Rect {
                x: 0,
                y: 0,
                w: 1000,
                h: 40
            })
        );
        assert_eq!(
            a.area,
            Rect {
                x: 0,
                y: 40,
                w: 600,
                h: 560
            }
        );
        // An old ui.toml with one "panel": both lists start there, and
        // moving one keeps the other in place.
        let mut old: Saved =
            toml::from_str("[[places]]\nblock = \"panel\"\nat = \"bottom\"\n").unwrap();
        assert_eq!(old.place(Block::Files), Place::Edge(Edge::Bottom));
        assert_eq!(old.place(Block::Changes), Place::Edge(Edge::Bottom));
        old.set_place(Block::Files, Place::Edge(Edge::Left));
        assert_eq!(old.place(Block::Files), Place::Edge(Edge::Left));
        assert_eq!(old.place(Block::Changes), Place::Edge(Edge::Bottom));
        assert!(!old.places.iter().any(|p| p.block == "panel"));
    }

    #[test]
    fn file_round_trip() {
        let dir = std::env::temp_dir().join(format!("ring-ui-{}", std::process::id()));
        let p = dir.join("ui.toml");
        assert_eq!(load(&p), Saved::default());
        let mut s = Saved::default();
        s.set_place(Block::Usage, Place::Edge(Edge::Top));
        save(&p, &s).unwrap();
        assert_eq!(load(&p), s);
        let _ = std::fs::remove_dir_all(dir);
    }
}
