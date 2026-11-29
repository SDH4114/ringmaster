//! Split layout: a binary tree of panes. Pure geometry, no rendering, so
//! it is easy to test.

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

#[derive(Clone, Debug)]
pub struct Layout {
    root: Node,
    /// Divider thickness in pixels.
    pub divider: usize,
}

impl Layout {
    pub fn new(pane: PaneId) -> Layout {
        Layout {
            root: Node::Leaf(pane),
            divider: 2,
        }
    }

    /// Panes in reading order (left-to-right, top-to-bottom per split).
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect(&self.root, &mut out);
        out
    }

    pub fn len(&self) -> usize {
        self.panes().len()
    }

    /// Splits `target`, putting `new` on the `dir` side. Each side gets half.
    pub fn split(&mut self, target: PaneId, new: PaneId, dir: Direction) -> bool {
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
    pub fn remove(&mut self, pane: PaneId) -> bool {
        if matches!(self.root, Node::Leaf(_)) {
            return false;
        }
        remove_from(&mut self.root, pane)
    }

    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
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
        let rects = self.rects(area);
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
        if a == b || !contains(&self.root, a) || !contains(&self.root, b) {
            return false;
        }
        const TEMP: PaneId = PaneId::MAX;
        for (from, to) in [(a, TEMP), (b, a), (TEMP, b)] {
            if let Some(Node::Leaf(id)) = find_leaf_mut(&mut self.root, from) {
                *id = to;
            }
        }
        true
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
        walk(&self.root)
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
    }
}
