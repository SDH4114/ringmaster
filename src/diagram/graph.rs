//! Boxes and links: what flowcharts and state diagrams are read into, and
//! their picture.

use std::collections::{HashMap, HashSet};

use super::layered::{self, Laid, Link, Space, Span};
use super::shape::{Ink, Item, Label, P, Pen, Picture, Side, arc, curve};
use crate::chat::page::Area;
use crate::engine::render::mix;

const NODES: usize = 200;
const EDGES: usize = 400;
const GROUPS: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Down,
    Up,
    Right,
    Left,
}

impl Dir {
    pub fn parse(s: &str) -> Option<Dir> {
        Some(match s.trim() {
            "TB" | "TD" => Dir::Down,
            "BT" => Dir::Up,
            "LR" => Dir::Right,
            "RL" => Dir::Left,
            _ => return None,
        })
    }

    fn sideways(self) -> bool {
        matches!(self, Dir::Right | Dir::Left)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Form {
    #[default]
    Rect,
    Round,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    Double,
    Ellipse,
    Flag,
    Diamond,
    Hexagon,
    LeanRight,
    LeanLeft,
    Trap,
    TrapDown,
    /// Where a state diagram begins and ends.
    Start,
    End,
    /// A fork or a join.
    Bar,
    Note,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tip {
    #[default]
    None,
    Arrow,
    Circle,
    Cross,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Line {
    #[default]
    Solid,
    Dotted,
    Thick,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    Node(usize),
    Group(usize),
}

impl Default for End {
    fn default() -> End {
        End::Node(0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub id: String,
    pub text: String,
    pub form: Form,
    /// Its shape was written, not only its name.
    pub told: bool,
    pub group: Option<usize>,
    /// What the diagram's author gave it.
    pub color: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Edge {
    /// While reading: the nodes as named.
    pub from: usize,
    pub to: usize,
    /// Afterwards: a name may be a group's.
    pub a: End,
    pub b: End,
    pub text: String,
    pub line: Line,
    pub start: Tip,
    pub end: Tip,
    pub len: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Group {
    pub id: String,
    pub title: String,
    pub parent: Option<usize>,
    pub dir: Option<Dir>,
}

#[derive(Clone, Debug)]
pub struct Graph {
    pub dir: Dir,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub groups: Vec<Group>,
}

/// Puts a graph together while it is read.
pub struct Maker {
    dir: Dir,
    pub nodes: Vec<Node>,
    edges: Vec<Edge>,
    pub groups: Vec<Group>,
    /// The groups being read, the innermost last, and what they name.
    pub open: Vec<usize>,
    named: Vec<Vec<usize>>,
    ids: HashMap<String, usize>,
}

impl Maker {
    pub fn new(dir: Dir) -> Maker {
        Maker {
            dir,
            nodes: Vec::new(),
            edges: Vec::new(),
            groups: Vec::new(),
            open: Vec::new(),
            named: Vec::new(),
            ids: HashMap::new(),
        }
    }

    pub fn turn(&mut self, dir: Dir) {
        match self.open.last() {
            Some(g) => self.groups[*g].dir = Some(dir),
            None => self.dir = dir,
        }
    }

    /// The node of this name, made when it is new.
    pub fn node(&mut self, id: &str) -> Option<usize> {
        let n = match self.ids.get(id) {
            Some(n) => *n,
            None if self.nodes.len() >= NODES || id.is_empty() => return None,
            None => {
                let n = self.nodes.len();
                self.nodes.push(Node {
                    id: id.into(),
                    text: id.into(),
                    ..Node::default()
                });
                self.ids.insert(id.into(), n);
                n
            }
        };
        if let Some(g) = self.open.last() {
            self.named[*g].push(n);
        }
        Some(n)
    }

    pub fn edge(&mut self, e: Edge) -> Option<()> {
        // Longer than this is a slip of the finger.
        if self.edges.len() >= EDGES || e.len > 20 {
            return None;
        }
        self.edges.push(e);
        Some(())
    }

    pub fn begin(&mut self, g: Group) -> Option<()> {
        if self.groups.len() >= GROUPS || g.id.is_empty() {
            return None;
        }
        self.groups.push(Group {
            parent: self.open.last().copied(),
            ..g
        });
        self.named.push(Vec::new());
        self.open.push(self.groups.len() - 1);
        Some(())
    }

    /// A box is in the group that ends first of those that name it.
    pub fn close(&mut self) -> Option<()> {
        let g = self.open.pop()?;
        for n in std::mem::take(&mut self.named[g]) {
            self.nodes[n].group.get_or_insert(g);
        }
        Some(())
    }

    pub fn finish(self) -> Option<Graph> {
        if !self.open.is_empty() || self.nodes.is_empty() {
            return None;
        }
        // Names of groups in links mean the group.
        let mut group_of = HashMap::new();
        for (i, g) in self.groups.iter().enumerate() {
            if group_of.insert(g.id.as_str(), i).is_some() {
                return None;
            }
        }
        let mut place = Vec::new();
        let mut nodes = Vec::new();
        for n in &self.nodes {
            match group_of.get(n.id.as_str()) {
                Some(_) if n.told => return None,
                Some(g) => place.push(End::Group(*g)),
                None => {
                    place.push(End::Node(nodes.len()));
                    nodes.push(n.clone());
                }
            }
        }
        let mut edges = self.edges.clone();
        for e in &mut edges {
            (e.a, e.b) = (place[e.from], place[e.to]);
        }
        let mut g = Graph {
            dir: self.dir,
            nodes,
            edges,
            groups: self.groups,
        };
        // A group with nothing in it is a box.
        for i in 0..g.groups.len() {
            let holds = g.nodes.iter().any(|n| g.within(n.group, i));
            if !holds {
                let n = End::Node(g.nodes.len());
                g.nodes.push(Node {
                    id: g.groups[i].id.clone(),
                    text: g.groups[i].title.clone(),
                    group: Some(i),
                    ..Node::default()
                });
                for e in &mut g.edges {
                    for end in [&mut e.a, &mut e.b] {
                        if *end == End::Group(i) {
                            *end = n;
                        }
                    }
                }
            }
        }
        // A link between a group and what is in it can't be drawn.
        let inside = |end: End, of: End| match (end, of) {
            (End::Node(n), End::Group(g_)) => g.within(g.nodes[n].group, g_),
            (End::Group(a), End::Group(b)) => g.within(Some(a), b),
            _ => false,
        };
        let wrong = g.edges.iter().any(|e| inside(e.a, e.b) || inside(e.b, e.a));
        (!wrong).then_some(g)
    }
}

/// What stands in the layout: a box, or a whole group with its content.
struct Unit {
    what: End,
    w: f32,
    h: f32,
    /// More room after it, for links to itself.
    more: f32,
    label: Label,
    content: Picture,
    /// Index of the group in this layout.
    group: Option<usize>,
}

/// An end of a link at a box.
struct Port {
    route: usize,
    next: f32,
    tip: bool,
    offset: f32,
}

impl Graph {
    pub fn within(&self, group: Option<usize>, outer: usize) -> bool {
        let mut at = group;
        while let Some(g) = at {
            if g == outer {
                return true;
            }
            at = self.groups[g].parent;
        }
        false
    }

    fn group_of(&self, e: End) -> Option<usize> {
        match e {
            End::Node(n) => self.nodes[n].group,
            End::Group(g) => Some(g),
        }
    }

    pub fn draw(&self, ink: Ink) -> Option<Picture> {
        // Groups without links from inside to the outside are laid out by
        // themselves, in the direction they want.
        let alone: Vec<bool> = (0..self.groups.len())
            .map(|g| {
                let own = |e: End| e != End::Group(g) && self.within(self.group_of(e), g);
                self.edges
                    .iter()
                    .filter(|e| e.a != End::Group(g) && e.b != End::Group(g))
                    .all(|e| own(e.a) == own(e.b))
                    && !self.edges.iter().any(|e| {
                        (e.a == End::Group(g) && own(e.b)) || (e.b == End::Group(g) && own(e.a))
                    })
            })
            .collect();
        self.compose(None, self.dir, &alone, ink)
    }

    fn compose(&self, scope: Option<usize>, dir: Dir, alone: &[bool], ink: Ink) -> Option<Picture> {
        // What is in this layout: boxes, groups as a whole, groups whose
        // boxes stand among the others.
        let mut groups: Vec<usize> = Vec::new();
        let mut units: Vec<Unit> = Vec::new();
        let mut unit_of: HashMap<usize, usize> = HashMap::new();
        let here = |g: Option<usize>, groups: &[usize]| {
            if g == scope {
                Some(None)
            } else {
                let at = g.and_then(|g| groups.iter().position(|x| *x == g));
                at.map(Some)
            }
        };
        let mut whole: HashMap<usize, usize> = HashMap::new();
        for (g, group) in self.groups.iter().enumerate() {
            let Some(parent) = here(group.parent, &groups) else {
                continue;
            };
            if scope == Some(g) {
                continue;
            }
            if !alone[g] {
                groups.push(g);
                continue;
            }
            let inner = self.compose(Some(g), group.dir.unwrap_or(dir), alone, ink)?;
            let content = framed(&group.title, inner, ink);
            whole.insert(g, units.len());
            units.push(Unit {
                what: End::Group(g),
                w: content.w,
                h: content.h,
                more: 0.0,
                label: Label::default(),
                content,
                group: parent,
            });
        }
        for (n, node) in self.nodes.iter().enumerate() {
            let Some(group) = here(node.group, &groups) else {
                continue;
            };
            let (label, w, h) = measure(node, dir, ink);
            unit_of.insert(n, units.len());
            units.push(Unit {
                what: End::Node(n),
                w,
                h,
                more: 0.0,
                label,
                content: Picture::default(),
                group,
            });
        }
        // Links of this layout: between units, or groups that are open here.
        enum At {
            Unit(usize),
            Open(usize),
        }
        let find = |e: End| match e {
            End::Node(n) => unit_of.get(&n).map(|u| At::Unit(*u)),
            End::Group(g) => whole.get(&g).map(|u| At::Unit(*u)).or_else(|| {
                let at = groups.iter().position(|x| *x == g)?;
                Some(At::Open(at))
            }),
        };
        let parent = |g: usize| {
            self.groups[groups[g]]
                .parent
                .and_then(|p| groups.iter().position(|x| *x == p))
        };
        let inside: Vec<Option<usize>> = units.iter().map(|u| u.group).collect();
        let in_open = |u: usize, g: usize| {
            let mut at = inside[u];
            while let Some(x) = at {
                if x == g {
                    return true;
                }
                at = parent(x);
            }
            false
        };
        // The boxes of each open group that nothing in it leads to, and
        // those that lead to nothing in it.
        let ends_of: Vec<(Vec<usize>, Vec<usize>)> = (0..groups.len())
            .map(|g| {
                let all: Vec<usize> = (0..units.len()).filter(|u| in_open(*u, g)).collect();
                let own: HashSet<usize> = all.iter().copied().collect();
                let (mut comes, mut goes) = (HashSet::new(), HashSet::new());
                for e in self.edges.iter().filter(|e| e.a != e.b) {
                    if let (Some(At::Unit(a)), Some(At::Unit(b))) = (find(e.a), find(e.b))
                        && own.contains(&a)
                        && own.contains(&b)
                    {
                        goes.insert(a);
                        comes.insert(b);
                    }
                }
                let without = |not: &HashSet<usize>| {
                    let some: Vec<usize> =
                        all.iter().filter(|u| !not.contains(u)).copied().collect();
                    if some.is_empty() { all.clone() } else { some }
                };
                (without(&comes), without(&goes))
            })
            .collect();
        let mut links: Vec<Link> = Vec::new();
        // The edge each link draws, and the open groups at its ends.
        let mut drawn: Vec<(usize, Option<usize>, Option<usize>)> = Vec::new();
        let mut loops: Vec<(usize, usize)> = Vec::new();
        let mut ghosts: Vec<(usize, usize)> = Vec::new();
        for (i, e) in self.edges.iter().enumerate() {
            let (Some(a), Some(b)) = (find(e.a), find(e.b)) else {
                continue;
            };
            // Of an open group its last box, or its first.
            let last = |g: usize| ends_of[g].1.clone();
            let first = |g: usize| ends_of[g].0.clone();
            let (from, ga) = match a {
                At::Unit(u) => (vec![u], None),
                At::Open(g) => (last(g), Some(g)),
            };
            let (to, gb) = match b {
                At::Unit(u) => (vec![u], None),
                At::Open(g) => (first(g), Some(g)),
            };
            let (&u, &v) = (from.last()?, to.first()?);
            if u == v {
                if ga.is_some() || gb.is_some() {
                    return None;
                }
                loops.push((u, i));
                continue;
            }
            if from.len() * to.len() < 200 {
                for x in &from {
                    ghosts.extend(to.iter().filter(|y| (*x, **y) != (u, v)).map(|y| (*x, *y)));
                }
            }
            let label = (!e.text.is_empty()).then(|| {
                let l = edge_label(&e.text, ink);
                if dir.sideways() {
                    (l.w + ink.pt(12.0), l.h + ink.pt(6.0), ink.pt(3.0))
                } else {
                    (l.h + ink.pt(2.0), ink.pt(2.0), l.w + ink.pt(12.0))
                }
            });
            links.push(Link {
                from: u,
                to: v,
                len: e.len.max(1),
                label,
                ghost: false,
            });
            drawn.push((i, ga, gb));
        }
        links.extend(ghosts.iter().take(2000).map(|(a, b)| Link {
            from: *a,
            to: *b,
            len: 1,
            label: None,
            ghost: true,
        }));
        for (u, e) in &loops {
            let l = edge_label(&self.edges[*e].text, ink);
            let size = if dir.sideways() { l.h } else { l.w };
            units[*u].more = units[*u].more.max(size + ink.pt(30.0));
        }

        // Parts that nothing connects are laid out one by one and packed.
        let mut part: Vec<usize> = (0..units.len()).collect();
        let join = |part: &mut Vec<usize>, a: usize, b: usize| {
            let (x, y) = (part[a].min(part[b]), part[a].max(part[b]));
            part.iter_mut().filter(|p| **p == y).for_each(|p| *p = x);
        };
        for l in &links {
            join(&mut part, l.from, l.to);
        }
        for g in 0..groups.len() {
            let all: Vec<usize> = (0..units.len()).filter(|u| in_open(*u, g)).collect();
            for w in all.windows(2) {
                join(&mut part, w[0], w[1]);
            }
        }
        let open: Vec<(Label, Option<usize>)> = (0..groups.len())
            .map(|g| (title(&self.groups[groups[g]].title, ink), parent(g)))
            .collect();
        let mut parts: Vec<Picture> = Vec::new();
        for p in 0..units.len() {
            let mine: Vec<usize> = (0..units.len()).filter(|u| part[*u] == p).collect();
            if mine.is_empty() {
                continue;
            }
            let mut pen = Pen::new(ink);
            let index: HashMap<usize, usize> =
                mine.iter().enumerate().map(|(i, u)| (*u, i)).collect();
            let picked: Vec<usize> = (0..links.len())
                .filter(|l| part[links[*l].from] == p)
                .collect();
            let own: Vec<Link> = picked
                .iter()
                .map(|l| Link {
                    from: index[&links[*l].from],
                    to: index[&links[*l].to],
                    ..links[*l]
                })
                .collect();
            let laid = place(&units, &mine, &own, &open, dir, ink)?;
            let heads = frames(&mut pen, &laid, &open, dir);
            let ends: Vec<_> = picked
                .iter()
                .filter(|l| !links[**l].ghost)
                .map(|l| drawn[*l])
                .collect();
            let lines = self.links(&mut pen, &units, &mine, &own, &ends, &laid, dir);
            for (at, g) in heads {
                let title = &open[g].0;
                let x = free(at, title, &lines, ink);
                pen.text(title, x, at.y + ink.pt(6.0), Side::Center);
            }
            for (i, u) in mine.iter().enumerate() {
                let (x, y) = turn(dir, laid.nodes[i]);
                self.unit(&mut pen, &mut units[*u], x, y);
                let own = loops.iter().filter(|(v, _)| v == u);
                for (_, e) in own {
                    self.circle(&mut pen, &units[*u], &self.edges[*e], (x, y), dir);
                }
            }
            parts.push(Picture::of(pen.items));
        }
        Some(packed(parts, dir, ink))
    }

    fn unit(&self, pen: &mut Pen, u: &mut Unit, x: f32, y: f32) {
        let End::Node(n) = u.what else {
            let mut content = std::mem::take(&mut u.content);
            content.shift((x - u.w / 2.0).round(), (y - u.h / 2.0).round());
            pen.items.append(&mut content.items);
            return;
        };
        let node = &self.nodes[n];
        let ink = pen.ink;
        let (fill, edge) = match (node.color, node.form) {
            (Some(c), _) => (mix(ink.bg, c, 0.24), mix(mix(ink.bg, ink.fg, 0.2), c, 0.75)),
            (_, Form::Diamond | Form::Hexagon) => {
                (mix(ink.bg, ink.tint, 0.13), mix(ink.bg, ink.tint, 0.62))
            }
            (_, Form::Note) => (mix(ink.bg, ink.tint, 0.09), mix(ink.bg, ink.tint, 0.3)),
            _ => (ink.soft(0.075), ink.soft(0.32)),
        };
        let at = Area::new((x - u.w / 2.0).round(), (y - u.h / 2.0).round(), u.w, u.h);
        let t = ink.pt(1.0).round().max(1.0);
        match node.form {
            Form::Rect | Form::Note => pen.card(at, ink.pt(4.0), fill, Some(edge)),
            Form::Round => pen.card(at, ink.pt(9.0), fill, Some(edge)),
            Form::Stadium => pen.card(at, u.h / 2.0, fill, Some(edge)),
            Form::Bar => pen.card(at, ink.pt(2.0), ink.soft(0.6), None),
            Form::Subroutine => {
                pen.card(at, ink.pt(3.0), fill, Some(edge));
                for x in [at.x + ink.pt(6.0), at.x + at.w - ink.pt(6.0) - t] {
                    pen.bar(Area::new(x.round(), at.y, t, at.h), edge);
                }
            }
            Form::Start => pen.fill(oval((x, y), u.w / 2.0, u.h / 2.0), ink.soft(0.75)),
            Form::End => {
                let r = u.w / 2.0;
                pen.shape(oval((x, y), r, r), ink.bg, ink.soft(0.75));
                pen.fill(oval((x, y), r * 0.55, r * 0.55), ink.soft(0.75));
            }
            Form::Cylinder => {
                let (rx, ry) = (u.w / 2.0, ink.pt(5.0));
                let (top, low) = (at.y + ry, at.y + at.h - ry);
                let half = std::f32::consts::PI;
                let mut around = arc((x, low), rx, ry, 0.0, half);
                around.extend(arc((x, top), rx, ry, half, 2.0 * half));
                pen.shape(around, fill, edge);
                pen.line(arc((x, top), rx, ry, 0.0, half), ink.pt(0.8), edge, None);
            }
            form => {
                let around: Vec<P> = outline(form, u.w, u.h, ink)
                    .iter()
                    .map(|p| (x + p.0, y + p.1))
                    .collect();
                pen.shape(around, fill, edge);
                if form == Form::Double {
                    let r = u.w / 2.0 - ink.pt(3.5);
                    let mut ring = oval((x, y), r, r);
                    ring.push(ring[0]);
                    pen.line(ring, ink.pt(0.8), edge, None);
                }
            }
        }
        let low = match node.form {
            Form::Cylinder => ink.pt(3.5),
            _ => 0.0,
        };
        let aside = match node.form {
            Form::Flag => ink.pt(5.0),
            _ => 0.0,
        };
        pen.centered(&u.label, x + aside, y + low);
    }

    /// A link from a box to itself, on its later side.
    fn circle(&self, pen: &mut Pen, u: &Unit, e: &Edge, (x, y): P, dir: Dir) {
        let ink = pen.ink;
        let (cross, along) = if dir.sideways() {
            (u.h, u.w)
        } else {
            (u.w, u.h)
        };
        let reach = (along * 0.28).min(ink.pt(14.0));
        let form = match u.what {
            End::Node(n) => outline(self.nodes[n].form, u.w, u.h, ink),
            End::Group(_) => boxed(u.w, u.h),
        };
        let side = |a: f32| {
            let turned: Vec<P> = form
                .iter()
                .map(|p| {
                    if dir.sideways() {
                        (p.0, p.1)
                    } else {
                        (p.1, p.0)
                    }
                })
                .collect();
            hit(&turned, a).map_or(cross / 2.0, |(_, far)| far)
        };
        let out = cross / 2.0 + ink.pt(20.0);
        let mut line = vec![(side(-reach), -reach)];
        let bend = |from: P, to: P, line: &mut Vec<P>| {
            curve(from, (out, from.1), (out, to.1), to, line);
        };
        bend((side(-reach), -reach), (side(reach), reach), &mut line);
        let at = |(c, a): P| {
            if dir.sideways() {
                (x + a, y + c)
            } else {
                (x + c, y + a)
            }
        };
        let line: Vec<P> = line.into_iter().map(at).collect();
        ends(pen, line, e);
        let l = edge_label(&e.text, ink);
        let far = side(0.0).max(cross / 2.0) + ink.pt(20.0);
        if dir.sideways() {
            pen.text(&l, x, y + far, Side::Center);
        } else {
            pen.text(&l, x + far, y - l.h / 2.0, Side::Left);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn links(
        &self,
        pen: &mut Pen,
        units: &[Unit],
        mine: &[usize],
        links: &[Link],
        drawn: &[(usize, Option<usize>, Option<usize>)],
        laid: &Laid,
        dir: Dir,
    ) -> Vec<Vec<P>> {
        let mut all = Vec::new();
        let ink = pen.ink;
        let form = |i: usize| {
            let u = &units[mine[i]];
            let points = match u.what {
                End::Node(n) => outline(self.nodes[n].form, u.w, u.h, ink),
                End::Group(_) => boxed(u.w, u.h),
            };
            // Across and along, later is more.
            let turned: Vec<P> = points
                .iter()
                .map(|p| match dir {
                    Dir::Down => (p.0, p.1),
                    Dir::Up => (p.0, -p.1),
                    Dir::Right => (p.1, p.0),
                    Dir::Left => (p.1, -p.0),
                })
                .collect();
            turned
        };
        let flat = |i: usize| {
            let u = &units[mine[i]];
            let half = if dir.sideways() { u.h } else { u.w } / 2.0;
            let least = ink.pt(if dir.sideways() { 6.0 } else { 10.0 });
            let wide = match u.what {
                End::Node(n) => match self.nodes[n].form {
                    Form::Rect | Form::Round | Form::Subroutine | Form::Note | Form::Cylinder => {
                        half - least
                    }
                    Form::Bar => half - ink.pt(4.0),
                    Form::Stadium if !dir.sideways() => half - u.h / 2.0,
                    Form::Diamond => half * 0.12,
                    Form::Start | Form::End => 0.0,
                    _ => half * 0.35,
                },
                End::Group(_) => half - least,
            };
            wide.max(0.0)
        };
        // Per box and side (later, earlier) the links that end there.
        let mut ports: Vec<[Vec<Port>; 2]> = mine.iter().map(|_| [vec![], vec![]]).collect();
        let ways: Vec<_> = links
            .iter()
            .zip(&laid.routes)
            .filter(|(l, _)| !l.ghost)
            .zip(drawn)
            .collect();
        for (k, ((l, route), (e, ..))) in ways.iter().enumerate() {
            let Some(r) = route else { continue };
            let edge = &self.edges[*e];
            let (a, b, tip_a, tip_b) = match r.back {
                true => (l.to, l.from, edge.end, edge.start),
                false => (l.from, l.to, edge.start, edge.end),
            };
            let far = |i: usize| laid.nodes[i].0;
            let next = r.stops.first().map_or(far(b), |s| s.cross) - far(a);
            let last = r.stops.last().map_or(far(a), |s| s.cross) - far(b);
            let port = |next: f32, tip: Tip| Port {
                route: k,
                next,
                tip: tip != Tip::None,
                offset: f32::NAN,
            };
            ports[a][0].push(port(next, tip_a));
            ports[b][1].push(port(last, tip_b));
        }
        let counts: Vec<[usize; 2]> = ports.iter().map(|p| [p[0].len(), p[1].len()]).collect();
        // Straight across where the box is wide enough for it. Of two
        // boxes the one with more links gives way, not both.
        for (k, ((l, route), _)) in ways.iter().enumerate() {
            let Some(r) = route else { continue };
            let (a, b) = if r.back {
                (l.to, l.from)
            } else {
                (l.from, l.to)
            };
            let mut set = |i: usize, side: usize, center: bool| {
                let p = ports[i][side].iter_mut().find(|p| p.route == k);
                let Some(p) = p else { return false };
                if center {
                    p.offset = 0.0;
                    return true;
                }
                let fits = p.next.abs() <= flat(i);
                if fits {
                    p.offset = p.next;
                }
                fits
            };
            if !r.stops.is_empty() {
                set(a, 0, false);
                set(b, 1, false);
            } else if counts[a][0] >= counts[b][1] {
                if set(a, 0, false) {
                    set(b, 1, true);
                } else if set(b, 1, false) {
                    set(a, 0, true);
                }
            } else if set(b, 1, false) {
                set(a, 0, true);
            } else if set(a, 0, false) {
                set(b, 1, true);
            }
        }
        for (i, sides) in ports.iter_mut().enumerate() {
            for side in sides {
                spread(side, flat(i), ink);
            }
        }
        for (k, ((l, route), (e, ga, gb))) in ways.iter().enumerate() {
            let Some(r) = route else { continue };
            let edge = &self.edges[*e];
            if edge.line == Line::Hidden {
                continue;
            }
            let (a, b) = if r.back {
                (l.to, l.from)
            } else {
                (l.from, l.to)
            };
            let offset = |i: usize, side: usize| {
                let p = ports[i][side].iter().find(|p| p.route == k);
                p.map_or(0.0, |p| p.offset)
            };
            let (oa, ob) = (offset(a, 0), offset(b, 1));
            let leaves = hit(&form(a), oa).map_or(0.0, |h| h.1);
            let comes = hit(&form(b), ob).map_or(0.0, |h| h.0);
            let tip = ink.pt(11.0);
            let (xa, xb) = (laid.nodes[a].0 + oa, laid.nodes[b].0 + ob);
            let mut line = vec![(xa, laid.nodes[a].1 + leaves)];
            let first = if r.back { edge.end } else { edge.start };
            // An arrow stands on a straight piece.
            let straight = if first == Tip::None { 0.3 } else { 1.0 };
            let mut at = (xa, laid.bands[a].1 + tip * straight);
            line.push(at);
            let mut to = |p: P, after: f32, line: &mut Vec<P>| {
                if (p.0 - at.0).abs() < 0.5 {
                    line.push(p);
                } else {
                    let mid = (p.1 - at.1) * 0.55;
                    curve(at, (at.0, at.1 + mid), (p.0, p.1 - mid), p, line);
                }
                at = (p.0, after);
                line.push(at);
            };
            for s in &r.stops {
                to((s.cross, s.from), s.to, &mut line);
            }
            let end = laid.nodes[b].1 + comes;
            to((xb, laid.bands[b].0 - tip), end, &mut line);
            let (first, last) = if r.back { (gb, ga) } else { (ga, gb) };
            if let Some(g) = first {
                line = outside(line, laid.groups[*g]);
            }
            if let Some(g) = last {
                line.reverse();
                line = outside(line, laid.groups[*g]);
                line.reverse();
            }
            if r.back {
                line.reverse();
            }
            let line: Vec<P> = line.into_iter().map(|p| turn(dir, p)).collect();
            all.push(line.clone());
            ends(pen, line, edge);
            if let Some(at) = r.label {
                let text = edge_label(&edge.text, ink);
                let (x, y) = turn(dir, at);
                if dir.sideways() {
                    pen.text(&text, x, y - text.h - ink.pt(4.0), Side::Center);
                } else {
                    pen.text(&text, x + ink.pt(6.0), y - text.h / 2.0, Side::Left);
                }
            }
        }
        all
    }
}

/// Places the ends of links at one side of a box that don't go straight.
fn spread(ports: &mut [Port], flat: f32, ink: Ink) {
    let straight: Vec<f32> = ports
        .iter()
        .map(|p| p.offset)
        .filter(|o| !o.is_nan())
        .collect();
    let kinds = |tip: bool| ports.iter().any(|p| p.offset.is_nan() && p.tip == tip);
    let mixed = kinds(true) && kinds(false);
    let step = ink.pt(10.0);
    for p in ports.iter_mut().filter(|p| p.offset.is_nan()) {
        let side = p.next.signum();
        let near = straight.iter().filter(|o| **o * side >= 0.0);
        let beside = near.map(|o| o.abs()).reduce(f32::max).map(|o| o + step);
        let mut off = beside.unwrap_or(0.0);
        // Arrows that come in and lines that go out don't share a place.
        if mixed && !p.tip {
            off += step;
        }
        let most = flat.max(if mixed { step.min(flat * 2.0) } else { 0.0 });
        p.offset = side * off.min(most);
        // No room beside a straight one: they come in together.
        let close = straight
            .iter()
            .find(|o| (**o - p.offset).abs() < step * 0.8);
        if let Some(o) = close {
            p.offset = *o;
        }
    }
}

/// The part of a line from where it leaves a box.
fn outside(line: Vec<P>, s: Span) -> Vec<P> {
    let within =
        |p: &P| p.0 >= s.cross.0 && p.0 <= s.cross.1 && p.1 >= s.along.0 && p.1 <= s.along.1;
    let Some(first) = line.iter().position(|p| !within(p)).filter(|i| *i > 0) else {
        return line;
    };
    let (mut a, mut b) = (line[first - 1], line[first]);
    for _ in 0..20 {
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        if within(&mid) { a = mid } else { b = mid }
    }
    let mut out = vec![b];
    out.extend_from_slice(&line[first..]);
    out
}

fn turn(dir: Dir, (cross, along): P) -> P {
    match dir {
        Dir::Down => (cross, along),
        Dir::Up => (cross, -along),
        Dir::Right => (along, cross),
        Dir::Left => (-along, cross),
    }
}

fn edge_label(t: &str, ink: Ink) -> Label {
    ink.label(t, 11.5, ink.soft(0.72), false, ink.pt(170.0))
}

fn title(t: &str, ink: Ink) -> Label {
    ink.label(t, 11.5, ink.soft(0.66), true, ink.pt(240.0))
}

fn place(
    units: &[Unit],
    mine: &[usize],
    links: &[Link],
    open: &[(Label, Option<usize>)],
    dir: Dir,
    ink: Ink,
) -> Option<Laid> {
    let side = dir.sideways();
    let nodes: Vec<layered::Node> = mine
        .iter()
        .map(|u| {
            let u = &units[*u];
            let (along, cross) = if side { (u.w, u.h) } else { (u.h, u.w) };
            layered::Node {
                along,
                lo: cross / 2.0,
                hi: cross / 2.0 + u.more,
                group: u.group,
            }
        })
        .collect();
    let groups: Vec<layered::Group> = open
        .iter()
        .map(|(l, parent)| {
            let (head, pad) = (l.h + ink.pt(14.0), ink.pt(14.0));
            let wide = l.w + 2.0 * pad;
            let (start, end, lo, hi) = match dir {
                Dir::Down => (head, pad, pad, pad),
                Dir::Up => (pad, head, pad, pad),
                _ => (pad, pad, head, pad),
            };
            layered::Group {
                parent: *parent,
                start,
                end,
                lo,
                hi,
                along: if side { wide } else { 0.0 },
                cross: if side { 0.0 } else { wide },
            }
        })
        .collect();
    let space = Space {
        rank: ink.pt(if side { 54.0 } else { 44.0 }),
        node: ink.pt(if side { 20.0 } else { 28.0 }),
        edge: ink.pt(16.0),
    };
    layered::lay(&nodes, links, &groups, space)
}

/// The frames of groups whose boxes stand among the others.
/// Returns where they are, for their titles.
fn frames(
    pen: &mut Pen,
    laid: &Laid,
    open: &[(Label, Option<usize>)],
    dir: Dir,
) -> Vec<(Area, usize)> {
    let mut out = Vec::new();
    let deep = |g: usize| {
        let mut n = 0;
        let mut at = open[g].1;
        while let Some(p) = at {
            (n, at) = (n + 1, open[p].1);
        }
        n
    };
    let mut order: Vec<usize> = (0..open.len()).collect();
    order.sort_by_key(|g| deep(*g));
    for g in order {
        let s = laid.groups[g];
        if s == Span::default() {
            continue;
        }
        let (a, b) = (
            turn(dir, (s.cross.0, s.along.0)),
            turn(dir, (s.cross.1, s.along.1)),
        );
        let (x, y) = (a.0.min(b.0).round(), a.1.min(b.1).round());
        let at = Area::new(x, y, (a.0 - b.0).abs().round(), (a.1 - b.1).abs().round());
        frame(pen, at, deep(g));
        out.push((at, g));
    }
    out
}

/// The middle of a group's title: over the middle of the group, or the
/// nearest place where no line runs through it.
fn free(at: Area, title: &Label, lines: &[Vec<P>], ink: Ink) -> f32 {
    let middle = at.x + at.w / 2.0;
    let most = ((at.w - title.w) / 2.0 - ink.pt(10.0)).max(0.0);
    let (top, end) = (at.y, at.y + title.h + ink.pt(6.0));
    let clear = |x: f32| {
        let half = title.w / 2.0 + ink.pt(6.0);
        lines.iter().flat_map(|l| l.windows(2)).all(|w| {
            let (a, b) = (w[0], w[1]);
            a.1.max(b.1) < top
                || a.1.min(b.1) > end
                || a.0.max(b.0) < x - half
                || a.0.min(b.0) > x + half
        })
    };
    let step = ink.pt(6.0);
    let far = (0..=(most / step) as usize).map(|i| i as f32 * step);
    far.flat_map(|d| [middle - d, middle + d])
        .find(|x| clear(*x))
        .unwrap_or(middle)
}

fn frame(pen: &mut Pen, at: Area, deep: usize) {
    let ink = pen.ink;
    let fill = ink.soft(0.025 + 0.025 * deep.min(4) as f32);
    pen.card(at, ink.pt(8.0), fill, Some(ink.soft(0.17)));
}

/// A picture inside the frame of its group.
fn framed(name: &str, mut inner: Picture, ink: Ink) -> Picture {
    let l = title(name, ink);
    let pad = ink.pt(14.0).round();
    let head = (l.h + pad).round();
    let w = inner.w.max(l.w) + 2.0 * pad;
    let h = inner.h + head + pad;
    let mut pen = Pen::new(ink);
    frame(&mut pen, Area::new(0.0, 0.0, w, h), 0);
    pen.text(&l, w / 2.0, ink.pt(6.0), Side::Center);
    inner.shift(((w - inner.w) / 2.0).round(), head);
    pen.items.append(&mut inner.items);
    Picture::of(pen.items)
}

/// Pictures beside each other in rows (or columns), none too long.
fn packed(parts: Vec<Picture>, dir: Dir, ink: Ink) -> Picture {
    let side = dir.sideways();
    let gap = ink.pt(28.0).round();
    let limit = ink.pt(if side { 460.0 } else { 700.0 });
    let (mut cross, mut along, mut high) = (0.0f32, 0.0f32, 0.0f32);
    let mut items: Vec<Item> = Vec::new();
    for mut p in parts {
        let (c, a) = if side { (p.h, p.w) } else { (p.w, p.h) };
        if cross > 0.0 && cross + c > limit {
            along += high + gap;
            (cross, high) = (0.0, 0.0);
        }
        if side {
            p.shift(along, cross);
        } else {
            p.shift(cross, along);
        }
        items.append(&mut p.items);
        cross += c + gap;
        high = high.max(a);
    }
    Picture::of(items)
}

/// The text of a box and how big it is.
fn measure(n: &Node, dir: Dir, ink: Ink) -> (Label, f32, f32) {
    let max = match n.form {
        Form::Diamond => 130.0,
        Form::Circle | Form::Double | Form::Hexagon => 150.0,
        _ => 210.0,
    };
    let color = if n.form == Form::Note {
        ink.soft(0.8)
    } else {
        ink.fg
    };
    let l = ink.label(&n.text, 12.5, color, false, ink.pt(max));
    let (w, h) = (l.w + ink.pt(26.0), l.h + ink.pt(17.0));
    let (w, h) = match n.form {
        Form::Start => (ink.pt(14.0), ink.pt(14.0)),
        Form::End => (ink.pt(18.0), ink.pt(18.0)),
        Form::Bar if dir.sideways() => (ink.pt(6.0), ink.pt(64.0)),
        Form::Bar => (ink.pt(74.0), ink.pt(6.0)),
        Form::Stadium => (w + ink.pt(6.0), h),
        Form::Subroutine => (w + ink.pt(12.0), h),
        Form::Cylinder => (w.max(ink.pt(60.0)), h + ink.pt(9.0)),
        Form::Circle | Form::Double => {
            let d = l.w.hypot(l.h) + ink.pt(if n.form == Form::Double { 24.0 } else { 16.0 });
            (d.max(ink.pt(34.0)), d.max(ink.pt(34.0)))
        }
        Form::Ellipse => (l.w * 1.3 + ink.pt(24.0), l.h * 1.4 + ink.pt(12.0)),
        // The text's corners touch the sides at most.
        Form::Diamond => {
            let a = l.w / 2.0 + l.h * 0.7 + ink.pt(14.0);
            let b = (l.h / 2.0 + ink.pt(1.0)) / (1.0 - (l.w / 2.0) / a);
            (2.0 * a, (2.0 * b).max(ink.pt(34.0)))
        }
        Form::Hexagon | Form::Flag => (w + ink.pt(14.0), h),
        Form::LeanRight | Form::LeanLeft | Form::Trap | Form::TrapDown => (w + ink.pt(22.0), h),
        _ => (w.max(ink.pt(44.0)), h),
    };
    // Even, so that the middle is a whole pixel.
    (l, (w / 2.0).ceil() * 2.0, (h / 2.0).ceil() * 2.0)
}

fn oval(mid: P, rx: f32, ry: f32) -> Vec<P> {
    let mut all = arc(mid, rx, ry, 0.0, std::f32::consts::TAU);
    all.pop();
    all
}

fn boxed(w: f32, h: f32) -> Vec<P> {
    let (a, b) = (w / 2.0, h / 2.0);
    vec![(-a, -b), (a, -b), (a, b), (-a, b)]
}

/// The outline of a box around its middle.
fn outline(form: Form, w: f32, h: f32, ink: Ink) -> Vec<P> {
    let (a, b) = (w / 2.0, h / 2.0);
    let s = ink.pt(11.0).min(a);
    match form {
        Form::Circle | Form::Double | Form::Ellipse | Form::Start | Form::End => {
            oval((0.0, 0.0), a, b)
        }
        Form::Diamond => vec![(0.0, -b), (a, 0.0), (0.0, b), (-a, 0.0)],
        Form::Hexagon => {
            vec![
                (s - a, -b),
                (a - s, -b),
                (a, 0.0),
                (a - s, b),
                (s - a, b),
                (-a, 0.0),
            ]
        }
        Form::LeanRight => vec![(s - a, -b), (a, -b), (a - s, b), (-a, b)],
        Form::LeanLeft => vec![(-a, -b), (a - s, -b), (a, b), (s - a, b)],
        Form::Trap => vec![(s - a, -b), (a - s, -b), (a, b), (-a, b)],
        Form::TrapDown => vec![(-a, -b), (a, -b), (a - s, b), (s - a, b)],
        Form::Flag => vec![(-a, -b), (a, -b), (a, b), (-a, b), (s - a, 0.0)],
        Form::Stadium => {
            let q = std::f32::consts::FRAC_PI_2;
            let mut all = arc((b - a, 0.0), b, b, q, 3.0 * q);
            all.extend(arc((a - b, 0.0), b, b, -q, q));
            all
        }
        _ => boxed(w, h),
    }
}

/// Where a line at `x` along the second axis meets an outline: first, last.
fn hit(points: &[P], x: f32) -> Option<(f32, f32)> {
    let mut found: Option<(f32, f32)> = None;
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        if (a.0.min(b.0)..=a.0.max(b.0)).contains(&x) {
            let t = if (b.0 - a.0).abs() < 1e-4 {
                0.0
            } else {
                (x - a.0) / (b.0 - a.0)
            };
            let y = a.1 + (b.1 - a.1) * t;
            let (lo, hi) = found.unwrap_or((y, y));
            found = Some((lo.min(y), hi.max(y)));
        }
    }
    found
}

/// A link's line with what is at its ends.
fn ends(pen: &mut Pen, mut line: Vec<P>, e: &Edge) {
    let color = pen.ink.soft(0.52);
    let width = pen.ink.pt(if e.line == Line::Thick { 2.4 } else { 1.2 });
    let tips = [e.end, e.start].map(|t| {
        let made = tip(pen.ink, &mut line, t, color);
        line.reverse();
        made
    });
    let on = pen.ink.pt(1.0);
    let dash = (e.line == Line::Dotted).then_some((3.5 * on, 3.0 * on));
    line.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
    // One straight stroke is one bar.
    let straight = |k: fn(&P) -> f32| line.iter().all(|p| (k(p) - k(&line[0])).abs() < 0.01);
    if line.len() > 2 && (straight(|p| p.0) || straight(|p| p.1)) {
        line = vec![line[0], line[line.len() - 1]];
    }
    pen.line(line, width, color, dash);
    pen.items.extend(tips.into_iter().flatten());
}

/// What is at the end of a line; the line ends before it.
pub fn tip(ink: Ink, line: &mut Vec<P>, tip: Tip, color: u32) -> Vec<Item> {
    let size = match tip {
        Tip::None => return Vec::new(),
        Tip::Arrow => ink.pt(8.5),
        Tip::Circle => ink.pt(7.0),
        Tip::Cross => ink.pt(4.0),
    };
    let Some(&end) = line.last() else {
        return Vec::new();
    };
    // Back along the line by the size of the tip.
    let mut left = size;
    let mut at = end;
    while let Some(p) = line.pop() {
        let far = (p.0 - at.0).hypot(p.1 - at.1);
        if far >= left && far > 0.0 {
            let t = left / far;
            at = (at.0 + (p.0 - at.0) * t, at.1 + (p.1 - at.1) * t);
            line.push(p);
            break;
        }
        left -= far;
        at = p;
    }
    let far = (end.0 - at.0).hypot(end.1 - at.1).max(0.01);
    let (dx, dy) = ((end.0 - at.0) / far, (end.1 - at.1) / far);
    let mut pen = Pen::new(ink);
    let to = |along: f32, aside: f32| {
        (
            end.0 - dx * along - dy * aside,
            end.1 - dy * along + dx * aside,
        )
    };
    match tip {
        Tip::Arrow => {
            let half = ink.pt(3.8);
            pen.fill(vec![end, to(size, half), to(size, -half)], color);
            // A little into the arrow, so nothing shows between.
            line.push(to(size * 0.8, 0.0));
        }
        Tip::Circle => {
            let r = size / 2.0 - ink.pt(0.6);
            let mut ring = oval(to(size / 2.0, 0.0), r, r);
            ring.push(ring[0]);
            pen.line(ring, ink.pt(1.2), color, None);
            line.push(at);
        }
        _ => {
            let r = ink.pt(3.6);
            let mid = to(size, 0.0);
            for s in [r, -r] {
                let ends = vec![(mid.0 - r, mid.1 - s), (mid.0 + r, mid.1 + s)];
                pen.line(ends, ink.pt(1.4), color, None);
            }
            line.push(end);
        }
    }
    pen.items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_goes_where_no_line_is() {
        let t = crate::config::Theme::ringmaster();
        let ink = Ink::new(&t, t.background, 0xd4a017, 1.0);
        let l = title("Payment", ink);
        let at = Area::new(0.0, 0.0, 400.0, 200.0);
        assert_eq!(free(at, &l, &[], ink), 200.0);
        let line = vec![(210.0, -40.0), (210.0, 40.0)];
        let x = free(at, &l, std::slice::from_ref(&line), ink);
        assert!(x + l.w / 2.0 < 210.0 || x - l.w / 2.0 > 210.0, "{x}");
        assert!(x - l.w / 2.0 > 0.0 && x + l.w / 2.0 < 400.0);
        // Below the title it doesn't matter.
        let low = vec![(210.0, 100.0), (210.0, 140.0)];
        assert_eq!(free(at, &l, &[low], ink), 200.0);
    }
}
