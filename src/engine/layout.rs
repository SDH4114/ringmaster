//! Split layout: a binary tree of panes, plus floating panes over it.
//! Pure geometry, no rendering, so it is easy to test.

pub type PaneId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x as f64
            && py >= self.y as f64
            && px < (self.x + self.w) as f64
            && py < (self.y + self.h) as f64
    }

    /// Whether the two share any pixel.
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// Which side the new pane goes to (Ghostty's `new_split:<dir>`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn parse(s: &str) -> Option<Direction> {
        Some(match s {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" | "top" => Direction::Up,
            "down" | "bottom" => Direction::Down,
            _ => return None,
        })
    }

    fn axis(self) -> Axis {
        match self {
            Direction::Left | Direction::Right => Axis::Horizontal,
            Direction::Up | Direction::Down => Axis::Vertical,
        }
    }
}

/// Horizontal = side by side (`a` left), Vertical = stacked (`a` top).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug)]
enum Node {
    Leaf(PaneId),
    Split {
        axis: Axis,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

/// A pane floating over the tiles: its place as fractions of the pane
/// area (so it keeps its place when the window changes size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Float {
    pub pane: PaneId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Smallest floating pane, as a fraction of the area.
const FLOAT_MIN: f32 = 0.15;

impl Float {
    fn rect(&self, area: Rect) -> Rect {
        let f = |v: f32, len: usize| (v.clamp(0.0, 1.0) * len as f32).round() as usize;
        Rect {
            x: area.x + f(self.x, area.w),
            y: area.y + f(self.y, area.h),
            w: f(self.w, area.w).max(1),
            h: f(self.h, area.h).max(1),
        }
    }

    /// Keeps it inside the area and not too small.
    fn clamp(&mut self) {
        self.w = self.w.clamp(FLOAT_MIN, 1.0);
        self.h = self.h.clamp(FLOAT_MIN, 1.0);
        self.x = self.x.clamp(0.0, 1.0 - self.w);
        self.y = self.y.clamp(0.0, 1.0 - self.h);
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    root: Node,
    /// Divider thickness in pixels.
    pub divider: usize,
    /// Panes over the tiles, the last on top.
    pub floating: Vec<Float>,
}

impl Layout {
    pub fn new(pane: PaneId) -> Layout {
        Layout {
            root: Node::Leaf(pane),
            divider: 2,
            floating: Vec::new(),
        }
    }

    /// Panes in reading order (left-to-right, top-to-bottom per split),
    /// then the floating ones, bottom to top.
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = self.tiled();
        out.extend(self.floating.iter().map(|f| f.pane));
        out
    }

    /// The panes in the split tree (not floating).
    pub fn tiled(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect(&self.root, &mut out);
        out
    }

    pub fn is_floating(&self, pane: PaneId) -> bool {
        self.floating.iter().any(|f| f.pane == pane)
    }

    /// Takes `pane` out of the tiles and floats it over them (not the
    /// last tile: something must stay behind).
    pub fn float(&mut self, pane: PaneId) -> bool {
        if !contains(&self.root, pane) || matches!(self.root, Node::Leaf(_)) {
            return false;
        }
        remove_from(&mut self.root, pane);
        let n = self.floating.len() as f32;
        let mut f = Float {
            pane,
            x: 0.2 + 0.03 * n,
            y: 0.15 + 0.03 * n,
            w: 0.6,
            h: 0.6,
        };
        f.clamp();
        self.floating.push(f);
        true
    }

    /// Floats `pane` at a saved place (fractions of the area).
    pub fn float_at(&mut self, pane: PaneId, x: f32, y: f32, w: f32, h: f32) -> bool {
        if !self.float(pane) {
            return false;
        }
        if let Some(f) = self.floating.iter_mut().find(|f| f.pane == pane) {
            (f.x, f.y, f.w, f.h) = (x, y, w, h);
            f.clamp();
        }
        true
    }

    /// Puts a floating pane back among the tiles, beside `near` (else the
    /// last tile).
    pub fn sink(&mut self, pane: PaneId, near: Option<PaneId>) -> bool {
        let Some(i) = self.floating.iter().position(|f| f.pane == pane) else {
            return false;
        };
        self.floating.remove(i);
        let tiles = self.tiled();
        let target = near
            .filter(|p| tiles.contains(p))
            .or(tiles.last().copied())
            .expect("a layout always has a tile");
        self.split(target, pane, Direction::Right)
    }

    /// Brings a floating pane to the top.
    pub fn raise(&mut self, pane: PaneId) {
        if let Some(i) = self.floating.iter().position(|f| f.pane == pane) {
            let f = self.floating.remove(i);
            self.floating.push(f);
        }
    }

    /// Moves a floating pane by (dx, dy) pixels of `area`, keeping it inside.
    pub fn move_float(&mut self, pane: PaneId, dx: f64, dy: f64, area: Rect) -> bool {
        let Some(f) = self.floating.iter_mut().find(|f| f.pane == pane) else {
            return false;
        };
        f.x += (dx / area.w.max(1) as f64) as f32;
        f.y += (dy / area.h.max(1) as f64) as f32;
        f.clamp();
        true
    }

    /// Grows a floating pane by (dw, dh) pixels (its top left stays).
    pub fn resize_float(&mut self, pane: PaneId, dw: f64, dh: f64, area: Rect) -> bool {
        let Some(f) = self.floating.iter_mut().find(|f| f.pane == pane) else {
            return false;
        };
        f.w = (f.w + (dw / area.w.max(1) as f64) as f32).min(1.0 - f.x);
        f.h = (f.h + (dh / area.h.max(1) as f64) as f32).min(1.0 - f.y);
        f.clamp();
        true
    }

    /// Moves `pane` (tiled or floating) to the `dir` side of `target`, a
    /// tile: what dropping a dragged pane on another one does.
    pub fn move_pane(&mut self, pane: PaneId, target: PaneId, dir: Direction) -> bool {
        if pane == target || !self.panes().contains(&pane) || !contains(&self.root, target) {
            return false;
        }
        if self.is_floating(pane) {
            self.floating.retain(|f| f.pane != pane);
        } else if !self.remove(pane) {
            return false;
        }
        self.split(target, pane, dir)
    }

    /// Puts all of `other` (another tab's layout) on the `dir` side of
    /// `target`, a tile: what dropping a tab onto a pane does. Its floating
    /// panes float here too.
    pub fn graft(&mut self, target: PaneId, dir: Direction, other: Layout) -> bool {
        if other.panes().iter().any(|p| self.panes().contains(p)) {
            return false;
        }
        let Some(node) = find_leaf_mut(&mut self.root, target) else {
            return false;
        };
        let old = Box::new(Node::Leaf(target));
        let fresh = Box::new(other.root);
        let (a, b) = match dir {
            Direction::Right | Direction::Down => (old, fresh),
            Direction::Left | Direction::Up => (fresh, old),
        };
        *node = Node::Split {
            axis: dir.axis(),
            ratio: 0.5,
            a,
            b,
        };
        self.floating.extend(other.floating);
        true
    }

    pub fn len(&self) -> usize {
        self.panes().len()
    }

    /// Splits `target`, putting `new` on the `dir` side. Each side gets half.
    /// A floating `target` splits the last tile instead.
    pub fn split(&mut self, target: PaneId, new: PaneId, dir: Direction) -> bool {
        let target = if self.is_floating(target) {
            self.tiled().last().copied().unwrap_or(target)
        } else {
            target
        };
        let Some(node) = find_leaf_mut(&mut self.root, target) else {
            return false;
        };
        let old = Box::new(Node::Leaf(target));
        let fresh = Box::new(Node::Leaf(new));
        let (a, b) = match dir {
            Direction::Right | Direction::Down => (old, fresh),
            Direction::Left | Direction::Up => (fresh, old),
        };
        *node = Node::Split {
            axis: dir.axis(),
            ratio: 0.5,
            a,
            b,
        };
        true
    }

    /// Removes a pane; its sibling takes the freed space. The last pane
    /// can't be removed (the caller closes the window instead).
    /// A floating pane just goes; the last tile gives its place to a
    /// floating pane, if there is one.
    pub fn remove(&mut self, pane: PaneId) -> bool {
        if let Some(i) = self.floating.iter().position(|f| f.pane == pane) {
            self.floating.remove(i);
            return true;
        }
        if let Node::Leaf(id) = self.root {
            if id != pane || self.floating.is_empty() {
                return false;
            }
            self.root = Node::Leaf(self.floating.remove(0).pane);
            return true;
        }
        remove_from(&mut self.root, pane)
    }

    /// Every pane's rectangle: the tiles, then the floating panes (later
    /// ones on top).
    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        let mut out = self.tiled_rects(area);
        out.extend(self.floating.iter().map(|f| (f.pane, f.rect(area))));
        out
    }

    pub fn tiled_rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        let mut out = Vec::new();
        layout_rects(&self.root, area, self.divider, &mut out, &mut Vec::new());
        out
    }

    /// Divider bars between panes, for drawing.
    pub fn dividers(&self, area: Rect) -> Vec<Rect> {
        let mut out = Vec::new();
        layout_rects(&self.root, area, self.divider, &mut Vec::new(), &mut out);
        out
    }

    pub fn next(&self, pane: PaneId, step: isize) -> Option<PaneId> {
        let panes = self.panes();
        let i = panes.iter().position(|&p| p == pane)? as isize;
        let n = panes.len() as isize;
        Some(panes[((i + step) % n + n) as usize % n as usize])
    }

    /// The pane next to `pane` in `dir`: the closest one that overlaps it
    /// on the other axis.
    pub fn neighbor(&self, pane: PaneId, dir: Direction, area: Rect) -> Option<PaneId> {
        let rects = self.tiled_rects(area);
        let (_, from) = *rects.iter().find(|(id, _)| *id == pane)?;
        let overlap = |a0: usize, a1: usize, b0: usize, b1: usize| a0.max(b0) < a1.min(b1);
        rects
            .iter()
            .filter(|(id, _)| *id != pane)
            .filter_map(|&(id, r)| {
                let (ok, dist) = match dir {
                    Direction::Left => (
                        r.x + r.w <= from.x && overlap(r.y, r.y + r.h, from.y, from.y + from.h),
                        from.x.saturating_sub(r.x + r.w),
                    ),
                    Direction::Right => (
                        r.x >= from.x + from.w && overlap(r.y, r.y + r.h, from.y, from.y + from.h),
                        r.x.saturating_sub(from.x + from.w),
                    ),
                    Direction::Up => (
                        r.y + r.h <= from.y && overlap(r.x, r.x + r.w, from.x, from.x + from.w),
                        from.y.saturating_sub(r.y + r.h),
                    ),
                    Direction::Down => (
                        r.y >= from.y + from.h && overlap(r.x, r.x + r.w, from.x, from.x + from.w),
                        r.y.saturating_sub(from.y + from.h),
                    ),
                };
                ok.then_some((dist, r.y, r.x, id))
            })
            .min()
            .map(|(.., id)| id)
    }

    /// Moves the nearest divider on `dir`'s axis around `pane` by `pixels`
    /// in `dir` (Ghostty's `resize_split:<dir>,<pixels>`).
    pub fn resize(&mut self, pane: PaneId, dir: Direction, pixels: usize, area: Rect) -> bool {
        resize_in(&mut self.root, pane, dir, pixels as f32, area, self.divider).unwrap_or(false)
    }

    /// Swaps two panes' places (sizes stay where they are).
    pub fn swap(&mut self, a: PaneId, b: PaneId) -> bool {
        let all = self.panes();
        if a == b || !all.contains(&a) || !all.contains(&b) {
            return false;
        }
        const TEMP: PaneId = PaneId::MAX;
        for (from, to) in [(a, TEMP), (b, a), (TEMP, b)] {
            if let Some(Node::Leaf(id)) = find_leaf_mut(&mut self.root, from) {
                *id = to;
            }
            for f in self.floating.iter_mut().filter(|f| f.pane == from) {
                f.pane = to;
            }
        }
        true
    }

    /// Puts `new` in the place of `old` (a tile or a floating pane).
    pub fn replace(&mut self, old: PaneId, new: PaneId) -> bool {
        if let Some(Node::Leaf(id)) = find_leaf_mut(&mut self.root, old) {
            *id = new;
            return true;
        }
        match self.floating.iter_mut().find(|f| f.pane == old) {
            Some(f) => {
                f.pane = new;
                true
            }
            None => false,
        }
    }

    /// The divider under (x, y), within `grab` pixels: its index (splits
    /// in pre-order) and whether it's vertical (moves left/right).
    pub fn divider_at(&self, area: Rect, x: f64, y: f64, grab: f64) -> Option<(usize, bool)> {
        let mut hit = None;
        let mut index = 0;
        find_divider(
            &self.root,
            area,
            self.divider,
            x,
            y,
            grab,
            &mut index,
            &mut hit,
        );
        hit
    }

    /// Puts divider `index` (from `divider_at`) at x or y.
    pub fn drag_divider(&mut self, index: usize, area: Rect, x: f64, y: f64) -> bool {
        let mut i = 0;
        drag_in(&mut self.root, area, self.divider, index, x, y, &mut i)
    }

    /// Makes panes equal size: each split's ratio follows how many panes
    /// sit on each side along the same axis.
    pub fn equalize(&mut self) {
        equalize_node(&mut self.root);
    }
}

/// The split tree with any value at the leaves: used to save a layout
/// (leaves = working folders) and rebuild it with new panes.
#[derive(Clone, Debug, PartialEq)]
pub enum Tree<T> {
    Leaf(T),
    Split {
        /// Side by side (`a` left); otherwise stacked (`a` on top).
        horizontal: bool,
        ratio: f32,
        a: Box<Tree<T>>,
        b: Box<Tree<T>>,
    },
}

impl<T> Tree<T> {
    pub fn map<U>(self, f: &mut impl FnMut(T) -> U) -> Tree<U> {
        match self {
            Tree::Leaf(v) => Tree::Leaf(f(v)),
            Tree::Split {
                horizontal,
                ratio,
                a,
                b,
            } => {
                let a = Box::new(a.map(f));
                let b = Box::new(b.map(f));
                Tree::Split {
                    horizontal,
                    ratio,
                    a,
                    b,
                }
            }
        }
    }

    /// Leaves in reading order (the same order as `Layout::panes`).
    pub fn leaves(&self) -> Vec<&T> {
        match self {
            Tree::Leaf(v) => vec![v],
            Tree::Split { a, b, .. } => {
                let mut out = a.leaves();
                out.extend(b.leaves());
                out
            }
        }
    }
}

impl Layout {
    /// The split tree; floating panes join it on the right (a saved
    /// layout has no floating panes).
    pub fn tree(&self) -> Tree<PaneId> {
        fn walk(n: &Node) -> Tree<PaneId> {
            match n {
                Node::Leaf(id) => Tree::Leaf(*id),
                Node::Split { axis, ratio, a, b } => Tree::Split {
                    horizontal: *axis == Axis::Horizontal,
                    ratio: *ratio,
                    a: Box::new(walk(a)),
                    b: Box::new(walk(b)),
                },
            }
        }
        let mut tree = walk(&self.root);
        for f in &self.floating {
            tree = Tree::Split {
                horizontal: true,
                ratio: 0.5,
                a: Box::new(tree),
                b: Box::new(Tree::Leaf(f.pane)),
            };
        }
        tree
    }

    pub fn from_tree(tree: &Tree<PaneId>) -> Layout {
        fn walk(t: &Tree<PaneId>) -> Node {
            match t {
                Tree::Leaf(id) => Node::Leaf(*id),
                Tree::Split {
                    horizontal,
                    ratio,
                    a,
                    b,
                } => Node::Split {
                    axis: if *horizontal {
                        Axis::Horizontal
                    } else {
                        Axis::Vertical
                    },
                    ratio: ratio.clamp(0.05, 0.95),
                    a: Box::new(walk(a)),
                    b: Box::new(walk(b)),
                },
            }
        }
        Layout {
            root: walk(tree),
            divider: 2,
            floating: Vec::new(),
        }
    }
}

fn collect(node: &Node, out: &mut Vec<PaneId>) {
    match node {
        Node::Leaf(id) => out.push(*id),
        Node::Split { a, b, .. } => {
            collect(a, out);
            collect(b, out);
        }
    }
}

fn contains(node: &Node, pane: PaneId) -> bool {
    match node {
        Node::Leaf(id) => *id == pane,
        Node::Split { a, b, .. } => contains(a, pane) || contains(b, pane),
    }
}

fn find_leaf_mut(node: &mut Node, pane: PaneId) -> Option<&mut Node> {
    match node {
        Node::Leaf(id) if *id == pane => Some(node),
        Node::Leaf(_) => None,
        Node::Split { a, b, .. } => {
            if contains(a, pane) {
                find_leaf_mut(a, pane)
            } else {
                find_leaf_mut(b, pane)
            }
        }
    }
}

fn remove_from(node: &mut Node, pane: PaneId) -> bool {
    let Node::Split { a, b, .. } = node else {
        return false;
    };
    let keep = if matches!(**a, Node::Leaf(id) if id == pane) {
        Some((**b).clone())
    } else if matches!(**b, Node::Leaf(id) if id == pane) {
        Some((**a).clone())
    } else {
        None
    };
    if let Some(sibling) = keep {
        *node = sibling;
        return true;
    }
    remove_from(a, pane) || remove_from(b, pane)
}

/// Splits `area` along `axis`: (first, divider, second).
#[allow(clippy::too_many_arguments)]
fn find_divider(
    node: &Node,
    area: Rect,
    divider: usize,
    x: f64,
    y: f64,
    grab: f64,
    index: &mut usize,
    hit: &mut Option<(usize, bool)>,
) {
    let Node::Split { axis, ratio, a, b } = node else {
        return;
    };
    let me = *index;
    *index += 1;
    let (ra, d, rb) = split_rect(area, *axis, *ratio, divider);
    let near = match axis {
        Axis::Horizontal => {
            x >= d.x as f64 - grab
                && x <= (d.x + d.w) as f64 + grab
                && y >= d.y as f64
                && y < (d.y + d.h) as f64
        }
        Axis::Vertical => {
            y >= d.y as f64 - grab
                && y <= (d.y + d.h) as f64 + grab
                && x >= d.x as f64
                && x < (d.x + d.w) as f64
        }
    };
    if near && hit.is_none() {
        *hit = Some((me, *axis == Axis::Horizontal));
    }
    find_divider(a, ra, divider, x, y, grab, index, hit);
    find_divider(b, rb, divider, x, y, grab, index, hit);
}

fn drag_in(
    node: &mut Node,
    area: Rect,
    divider: usize,
    target: usize,
    x: f64,
    y: f64,
    i: &mut usize,
) -> bool {
    let Node::Split { axis, ratio, a, b } = node else {
        return false;
    };
    let (ra, _, rb) = split_rect(area, *axis, *ratio, divider);
    if *i == target {
        let (start, size, at) = match axis {
            Axis::Horizontal => (area.x as f64, area.w, x),
            Axis::Vertical => (area.y as f64, area.h, y),
        };
        let usable = size.saturating_sub(divider).max(1) as f64;
        *ratio = (((at - start) / usable) as f32).clamp(0.05, 0.95);
        return true;
    }
    *i += 1;
    drag_in(a, ra, divider, target, x, y, i) || drag_in(b, rb, divider, target, x, y, i)
}

fn split_rect(area: Rect, axis: Axis, ratio: f32, divider: usize) -> (Rect, Rect, Rect) {
    match axis {
        Axis::Horizontal => {
            let usable = area.w.saturating_sub(divider);
            let wa = ((usable as f32) * ratio).round() as usize;
            let a = Rect { w: wa, ..area };
            let d = Rect {
                x: area.x + wa,
                w: divider.min(area.w),
                ..area
            };
            let b = Rect {
                x: area.x + wa + divider,
                w: usable - wa,
                ..area
            };
            (a, d, b)
        }
        Axis::Vertical => {
            let usable = area.h.saturating_sub(divider);
            let ha = ((usable as f32) * ratio).round() as usize;
            let a = Rect { h: ha, ..area };
            let d = Rect {
                y: area.y + ha,
                h: divider.min(area.h),
                ..area
            };
            let b = Rect {
                y: area.y + ha + divider,
                h: usable - ha,
                ..area
            };
            (a, d, b)
        }
    }
}

fn layout_rects(
    node: &Node,
    area: Rect,
    divider: usize,
    panes: &mut Vec<(PaneId, Rect)>,
    dividers: &mut Vec<Rect>,
) {
    match node {
        Node::Leaf(id) => panes.push((*id, area)),
        Node::Split { axis, ratio, a, b } => {
            let (ra, d, rb) = split_rect(area, *axis, *ratio, divider);
            dividers.push(d);
            layout_rects(a, ra, divider, panes, dividers);
            layout_rects(b, rb, divider, panes, dividers);
        }
    }
}

/// Returns Some(true) once a split was resized, None if `pane` isn't in
/// this subtree.
fn resize_in(
    node: &mut Node,
    pane: PaneId,
    dir: Direction,
    pixels: f32,
    area: Rect,
    divider: usize,
) -> Option<bool> {
    let Node::Split { axis, ratio, a, b } = node else {
        return matches!(node, Node::Leaf(id) if *id == pane).then_some(false);
    };
    let (ra, _, rb) = split_rect(area, *axis, *ratio, divider);
    let in_a = contains(a, pane);
    let inner = if in_a {
        resize_in(a, pane, dir, pixels, ra, divider)?
    } else {
        resize_in(b, pane, dir, pixels, rb, divider)?
    };
    if inner {
        return Some(true);
    }
    if *axis != dir.axis() {
        return Some(false);
    }
    let size = match axis {
        Axis::Horizontal => area.w,
        Axis::Vertical => area.h,
    }
    .saturating_sub(divider)
    .max(1) as f32;
    let delta = match dir {
        Direction::Left | Direction::Up => -pixels,
        Direction::Right | Direction::Down => pixels,
    };
    *ratio = (*ratio + delta / size).clamp(0.1, 0.9);
    Some(true)
}

/// Number of panes along `axis` (nested splits on the other axis count 1).
fn count_along(node: &Node, axis: Axis) -> usize {
    match node {
        Node::Split { axis: ax, a, b, .. } if *ax == axis => {
            count_along(a, axis) + count_along(b, axis)
        }
        _ => 1,
    }
}

fn equalize_node(node: &mut Node) {
    if let Node::Split { axis, ratio, a, b } = node {
        let na = count_along(a, *axis) as f32;
        let nb = count_along(b, *axis) as f32;
        *ratio = na / (na + nb);
        equalize_node(a);
        equalize_node(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_panes() {
        let area = Rect {
            x: 0,
            y: 0,
            w: 1000,
            h: 500,
        };
        let mut l = Layout::new(1);
        assert!(!l.float(1), "the last tile stays");
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        assert!(l.float(2));
        assert_eq!(l.tiled(), vec![1, 3]);
        assert_eq!(l.panes(), vec![1, 3, 2]);
        assert!(l.is_floating(2));
        // Drawn last (on top), inside the area.
        let rects = l.rects(area);
        assert_eq!(rects.last().unwrap().0, 2);
        let r = rects.last().unwrap().1;
        assert_eq!((r.x, r.y, r.w, r.h), (200, 75, 600, 300));
        // Moving keeps it inside.
        assert!(l.move_float(2, 5000.0, -5000.0, area));
        let r = l.rects(area).last().unwrap().1;
        assert_eq!((r.x, r.y), (400, 0));
        assert!(l.resize_float(2, -10_000.0, 0.0, area));
        assert_eq!(l.floating[0].w, FLOAT_MIN);
        // Splitting a floating pane splits a tile.
        assert!(l.split(2, 4, Direction::Right));
        assert_eq!(l.tiled(), vec![1, 3, 4]);
        // Neighbors are tiles only.
        assert_eq!(l.neighbor(1, Direction::Right, area), Some(3));
        // Back among the tiles, beside 1.
        assert!(l.sink(2, Some(1)));
        assert_eq!(l.tiled(), vec![1, 2, 3, 4]);
        assert!(l.floating.is_empty());
    }

    #[test]
    fn a_dragged_floating_pane_lands_beside_a_tile() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        assert!(l.float(3));
        // Dropped on the left side of 1: a tile again, left of it.
        assert!(l.move_pane(3, 1, Direction::Left));
        assert!(!l.is_floating(3));
        assert_eq!(l.tiled(), vec![3, 1, 2]);
        assert!(l.floating.is_empty());
    }

    #[test]
    fn last_tile_gives_way_to_a_floating_pane() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.float(2);
        assert!(l.remove(1));
        assert_eq!(l.panes(), vec![2]);
        assert!(l.floating.is_empty());
        assert!(!l.remove(2));
        // A floating pane goes without touching the tiles.
        l.split(2, 3, Direction::Down);
        l.float(3);
        assert!(l.remove(3));
        assert_eq!(l.panes(), vec![2]);
    }

    #[test]
    fn a_saved_floating_pane_floats_again_in_place() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        assert!(l.float_at(2, 0.3, 0.2, 0.4, 0.5));
        assert!(l.is_floating(2));
        let f = &l.floating[0];
        assert_eq!((f.x, f.y, f.w, f.h), (0.3, 0.2, 0.4, 0.5));
        // Off the edge or too small: kept inside and big enough.
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.float_at(2, 0.9, 0.9, 0.01, 0.5);
        let f = &l.floating[0];
        assert!(f.x + f.w <= 1.0 && f.w >= FLOAT_MIN);
        // The last tile can't float.
        assert!(!Layout::new(1).float_at(1, 0.0, 0.0, 0.5, 0.5));
    }

    #[test]
    fn grafting_another_tab_beside_a_pane() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        let mut other = Layout::new(3);
        other.split(3, 4, Direction::Down);
        other.float(4);
        assert!(l.graft(1, Direction::Left, other.clone()));
        assert_eq!(l.tiled(), vec![3, 1, 2]);
        assert!(l.is_floating(4));
        assert!(
            !l.graft(2, Direction::Up, other),
            "its panes are here already"
        );
        assert!(!l.graft(9, Direction::Up, Layout::new(5)));
    }

    #[test]
    fn moving_panes_by_drag_and_drop() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Right);
        // 3 onto 1's left: 3, 1, 2.
        assert!(l.move_pane(3, 1, Direction::Left));
        assert_eq!(l.panes(), vec![3, 1, 2]);
        assert!(!l.move_pane(1, 1, Direction::Left));
        assert!(!l.move_pane(9, 1, Direction::Left));
        // A floating pane drops into the tiles.
        l.float(2);
        assert!(l.move_pane(2, 3, Direction::Up));
        assert!(l.floating.is_empty());
        assert_eq!(l.panes(), vec![2, 3, 1]);
        // The tree (saved sessions) has floating panes as tiles.
        l.float(1);
        assert_eq!(l.tree().leaves(), vec![&2, &3, &1]);
        // Swapping works with a floating pane too.
        assert!(l.swap(1, 2));
        assert_eq!(l.panes(), vec![1, 3, 2]);
        assert!(l.is_floating(2));
    }

    #[test]
    fn tree_round_trip() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Up);
        let t = l.tree();
        assert_eq!(t.leaves(), vec![&1, &3, &2]);
        let back = Layout::from_tree(&t.clone().map(&mut |id| id + 10));
        assert_eq!(back.panes(), vec![11, 13, 12]);
        assert_eq!(back.tree(), t.map(&mut |id| id + 10));
    }

    const AREA: Rect = Rect {
        x: 0,
        y: 0,
        w: 102,
        h: 52,
    };

    #[test]
    fn split_right_then_down() {
        let mut l = Layout::new(1);
        assert!(l.split(1, 2, Direction::Right));
        assert!(l.split(2, 3, Direction::Down));
        assert_eq!(l.panes(), [1, 2, 3]);
        let rects = l.rects(AREA);
        assert_eq!(
            rects[0],
            (
                1,
                Rect {
                    x: 0,
                    y: 0,
                    w: 50,
                    h: 52
                }
            )
        );
        assert_eq!(
            rects[1],
            (
                2,
                Rect {
                    x: 52,
                    y: 0,
                    w: 50,
                    h: 25
                }
            )
        );
        assert_eq!(
            rects[2],
            (
                3,
                Rect {
                    x: 52,
                    y: 27,
                    w: 50,
                    h: 25
                }
            )
        );
        assert_eq!(l.dividers(AREA).len(), 2);
    }

    #[test]
    fn split_left_puts_new_pane_first() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Left);
        assert_eq!(l.panes(), [2, 1]);
    }

    #[test]
    fn remove_gives_space_to_sibling() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        assert!(l.remove(2));
        assert_eq!(l.panes(), [1, 3]);
        assert_eq!(l.rects(AREA)[1].1.h, 52);
        assert!(l.remove(1));
        assert!(!l.remove(3), "last pane stays");
    }

    #[test]
    fn neighbors() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        assert_eq!(l.neighbor(1, Direction::Right, AREA), Some(2));
        assert_eq!(l.neighbor(3, Direction::Up, AREA), Some(2));
        assert_eq!(l.neighbor(3, Direction::Left, AREA), Some(1));
        assert_eq!(l.neighbor(1, Direction::Left, AREA), None);
        assert_eq!(l.next(3, 1), Some(1));
        assert_eq!(l.next(1, -1), Some(3));
    }

    #[test]
    fn resize_and_equalize() {
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        assert!(l.resize(1, Direction::Right, 10, AREA));
        assert_eq!(l.rects(AREA)[0].1.w, 60);
        // No vertical split exists, so up/down does nothing.
        assert!(!l.resize(1, Direction::Down, 10, AREA));
        l.split(2, 3, Direction::Right);
        l.equalize();
        let widths: Vec<usize> = l
            .rects(Rect { w: 104, ..AREA })
            .iter()
            .map(|(_, r)| r.w)
            .collect();
        assert_eq!(widths, [34, 33, 33]);
    }

    #[test]
    fn drag_dividers() {
        let area = Rect {
            x: 0,
            y: 0,
            w: 1002,
            h: 600,
        };
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        // The vertical bar between 1 and 2 sits at x = 500.
        assert_eq!(l.divider_at(area, 501.0, 100.0, 3.0), Some((0, true)));
        assert_eq!(l.divider_at(area, 200.0, 100.0, 3.0), None);
        // The horizontal bar in the right half.
        assert_eq!(l.divider_at(area, 700.0, 299.0, 3.0), Some((1, false)));
        assert!(l.drag_divider(0, area, 250.0, 0.0));
        assert_eq!(l.rects(area)[0].1.w, 250);
        // Clamped: never a zero-size pane.
        assert!(l.drag_divider(1, area, 0.0, -50.0));
        assert!(l.rects(area)[1].1.h > 0);
    }

    #[test]
    fn swaps_panes() {
        let area = Rect {
            x: 0,
            y: 0,
            w: 1002,
            h: 600,
        };
        let mut l = Layout::new(1);
        l.split(1, 2, Direction::Right);
        l.split(2, 3, Direction::Down);
        let before: Vec<Rect> = l.rects(area).iter().map(|r| r.1).collect();
        assert!(l.swap(1, 3));
        assert_eq!(l.panes(), vec![3, 2, 1]);
        let after: Vec<Rect> = l.rects(area).iter().map(|r| r.1).collect();
        assert_eq!(before, after, "the places keep their sizes");
        assert!(!l.swap(1, 9));
        assert!(!l.swap(2, 2));
        assert!(l.replace(2, 7));
        assert!(!l.replace(2, 8), "it is gone");
        assert_eq!(l.panes(), vec![3, 7, 1]);
        l.float(7);
        assert!(l.replace(7, 9) && l.is_floating(9));
    }
}
