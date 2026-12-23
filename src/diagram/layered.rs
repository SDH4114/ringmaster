//! Places the boxes of a flowchart in ranks: links point from one rank to
//! a later one, cross as little as a few sweeps find, and run straight
//! where they can. Groups keep their boxes together. No text and no
//! drawing here: sizes in, places out, the same for the same input.
//!
//! "along" is the direction the links point in, "cross" the other one.

use std::collections::VecDeque;

/// More places than these (boxes, and links passing a rank) aren't laid
/// out: such a picture is no help, and the time stays short.
const ITEMS: usize = 2500;
const RANKS: usize = 400;

pub struct Node {
    pub along: f32,
    /// How far it reaches from its middle, both ways across.
    pub lo: f32,
    pub hi: f32,
    pub group: Option<usize>,
}

pub struct Link {
    pub from: usize,
    pub to: usize,
    /// At least so many ranks long.
    pub len: usize,
    /// The room for its label: along, and across to both sides.
    pub label: Option<(f32, f32, f32)>,
    /// Only keeps the order of the ranks; it isn't drawn.
    pub ghost: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Group {
    pub parent: Option<usize>,
    /// Room inside it, before and after along, and on both sides across.
    pub start: f32,
    pub end: f32,
    pub lo: f32,
    pub hi: f32,
    /// It is at least so big.
    pub along: f32,
    pub cross: f32,
}

#[derive(Clone, Copy)]
pub struct Space {
    /// Between ranks.
    pub rank: f32,
    /// Between boxes of a rank.
    pub node: f32,
    /// Beside a link that passes.
    pub edge: f32,
}

/// A place a link runs straight through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub cross: f32,
    pub from: f32,
    pub to: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Route {
    /// It points against the ranks; the stops are in the ranks' order.
    pub back: bool,
    pub stops: Vec<Stop>,
    /// The middle of its label: across, along.
    pub label: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    pub cross: (f32, f32),
    pub along: (f32, f32),
}

#[derive(Default)]
pub struct Laid {
    /// The middle of each box: across, along.
    pub nodes: Vec<(f32, f32)>,
    /// Where the rank of each box begins and ends.
    pub bands: Vec<(f32, f32)>,
    /// None for ghosts.
    pub routes: Vec<Option<Route>>,
    pub groups: Vec<Span>,
}

/// A box, or a place where a link passes a rank.
struct Thing {
    along: f32,
    lo: f32,
    hi: f32,
    group: Option<usize>,
    rank: usize,
    passes: bool,
}

pub fn lay(nodes: &[Node], links: &[Link], groups: &[Group], space: Space) -> Option<Laid> {
    if nodes.is_empty() {
        return Some(Laid::default());
    }
    let paths: Vec<Vec<usize>> = (0..groups.len()).map(|g| path_of(g, groups)).collect();
    let path = |g: Option<usize>| g.map_or(&[][..], |g| &paths[g][..]);

    // Labels and parallel links need a rank between: all links are twice
    // as long then, and the ranks half as far apart.
    let mut pairs: Vec<(usize, usize)> = links
        .iter()
        .filter(|l| !l.ghost)
        .map(|l| (l.from.min(l.to), l.from.max(l.to)))
        .collect();
    let count = pairs.len();
    pairs.sort_unstable();
    pairs.dedup();
    let double = pairs.len() < count || links.iter().any(|l| l.label.is_some());
    let step = if double { 2 } else { 1 };
    let (ranks, back) = ranks(nodes, links, &paths, step)?;
    let depth = ranks.iter().max()? + 1;
    if depth > RANKS {
        return None;
    }

    let mut things: Vec<Thing> = nodes
        .iter()
        .zip(&ranks)
        .map(|(n, r)| Thing {
            along: n.along,
            lo: n.lo,
            hi: n.hi,
            group: n.group,
            rank: *r,
            passes: false,
        })
        .collect();
    // The ranks each group is in, by its boxes.
    let mut spans = vec![(usize::MAX, 0usize); groups.len()];
    for t in &things {
        for g in path(t.group) {
            spans[*g] = (spans[*g].0.min(t.rank), spans[*g].1.max(t.rank));
        }
    }
    let mut near: Vec<(usize, usize)> = Vec::new();
    // Per link: what it goes through, in the ranks' order, and which of
    // them has its label.
    let mut chains: Vec<(Vec<usize>, Option<usize>)> = Vec::new();
    for (l, back) in links.iter().zip(&back) {
        if l.ghost {
            chains.push((Vec::new(), None));
            continue;
        }
        let (a, b) = if *back {
            (l.to, l.from)
        } else {
            (l.from, l.to)
        };
        let (ra, rb) = (ranks[a], ranks[b]);
        let mut chain = vec![a];
        // Beside the box it comes from: there one looks for it.
        let named = l.label.map(|_| if *back { rb - 1 } else { ra + 1 });
        let mut label = None;
        let (pa, pb) = (path(nodes[a].group), path(nodes[b].group));
        let shared = pa.iter().zip(pb).take_while(|(x, y)| x == y).count();
        for r in ra + 1..rb {
            // Inside the groups it leaves as long as they last.
            let of = |p: &[usize], fits: &dyn Fn(usize) -> bool| {
                let inner = p[shared..].iter().rev().find(|g| fits(**g));
                inner.copied()
            };
            let group = of(pa, &|g| spans[g].1 >= r)
                .or_else(|| of(pb, &|g| spans[g].0 <= r))
                .or(pa[..shared].last().copied());
            let size = l.label.filter(|_| named == Some(r));
            if size.is_some() {
                label = Some(things.len());
            }
            let (along, lo, hi) = size.unwrap_or_default();
            chain.push(things.len());
            things.push(Thing {
                along,
                lo,
                hi,
                group,
                rank: r,
                passes: true,
            });
            if things.len() > ITEMS {
                return None;
            }
        }
        chain.push(b);
        near.extend(chain.windows(2).map(|w| (w[0], w[1])));
        chains.push((chain, label));
    }
    // A group is there on every rank between its first and last.
    for (g, span) in spans.iter().enumerate().filter(|(_, s)| s.0 != usize::MAX) {
        let mut there = vec![false; depth];
        for t in things.iter().filter(|t| path(t.group).contains(&g)) {
            there[t.rank] = true;
        }
        for r in (span.0..=span.1).filter(|r| !there[*r]) {
            things.push(Thing {
                along: 0.0,
                lo: 0.0,
                hi: 0.0,
                group: Some(g),
                rank: r,
                passes: true,
            });
        }
        if things.len() > ITEMS {
            return None;
        }
    }

    let mut order = Order::new(&things, &near, &paths, depth);
    order.sweep();
    let cross = across(&things, &order.rows, &chains, &near, groups, &paths, space)?;

    // Along: ranks as high as their highest box, room for the groups that
    // begin or end between them.
    let mut inner_first: Vec<usize> = (0..groups.len()).collect();
    inner_first.sort_by_key(|g| std::cmp::Reverse(paths[*g].len()));
    let mut before = vec![0.0f32; groups.len()];
    let mut after = vec![0.0f32; groups.len()];
    for &g in &inner_first {
        before[g] += groups[g].start;
        after[g] += groups[g].end;
        if let Some(p) = groups[g].parent.filter(|_| spans[g].0 != usize::MAX) {
            if spans[p].0 == spans[g].0 {
                before[p] = before[p].max(before[g]);
            }
            if spans[p].1 == spans[g].1 {
                after[p] = after[p].max(after[g]);
            }
        }
    }
    let mut high = vec![0.0f32; depth];
    for t in &things {
        high[t.rank] = high[t.rank].max(t.along);
    }
    let gap = space.rank / step as f32;
    let mut slack = vec![0.0f32; groups.len()];
    let mut tops = Vec::new();
    // Twice, for groups that are longer than what is in them.
    for _ in 0..2 {
        tops.clear();
        let mut y = 0.0f32;
        for (r, tall) in high.iter().enumerate() {
            let most = |v: &[f32], side: &dyn Fn(&(usize, usize)) -> usize, at: usize| {
                let there = spans.iter().zip(v).filter(|(s, _)| s.0 != usize::MAX);
                there
                    .filter(|(s, _)| side(s) == at)
                    .map(|(_, v)| *v)
                    .fold(0.0, f32::max)
            };
            if r > 0 {
                y += gap + most(&after, &|s| s.1, r - 1) + most(&slack, &|s| s.1, r - 1);
            }
            y += most(&before, &|s| s.0, r);
            tops.push(y);
            y += tall;
        }
        for &g in &inner_first {
            let (a, z) = spans[g];
            if a != usize::MAX {
                let long = tops[z] + high[z] + after[g] - tops[a] + before[g];
                slack[g] = (groups[g].along - long).max(0.0);
            }
        }
    }
    let band = |r: usize| (tops[r], tops[r] + high[r]);
    let middle = |r: usize| tops[r] + high[r] / 2.0;
    let mut out = Laid {
        nodes: Vec::new(),
        bands: Vec::new(),
        routes: Vec::new(),
        groups: vec![Span::default(); groups.len()],
    };
    for (i, r) in ranks.iter().enumerate() {
        out.nodes.push((cross.things[i], middle(*r)));
        out.bands.push(band(*r));
    }
    for ((l, back), (chain, label)) in links.iter().zip(back).zip(chains) {
        let stops = chain.iter().skip(1).rev().skip(1).rev().map(|t| {
            let (from, to) = band(things[*t].rank);
            Stop {
                cross: cross.things[*t],
                from,
                to,
            }
        });
        out.routes.push((!l.ghost).then(|| Route {
            back,
            stops: stops.collect(),
            label: label.map(|t| (cross.things[t], middle(things[t].rank))),
        }));
    }
    for (g, (a, z)) in spans.iter().enumerate().filter(|(_, s)| s.0 != usize::MAX) {
        out.groups[g] = Span {
            cross: cross.groups[g],
            along: (
                tops[*a] - before[g],
                tops[*z] + high[*z] + after[g] + slack[g],
            ),
        };
    }
    Some(out)
}

/// The groups around `g`, the outermost first, and itself.
fn path_of(g: usize, groups: &[Group]) -> Vec<usize> {
    let mut out = vec![g];
    let mut at = g;
    while let Some(p) = groups[at].parent.filter(|_| out.len() <= groups.len()) {
        out.push(p);
        at = p;
    }
    out.reverse();
    out
}

/// The rank of each node, and which links are turned around to have no
/// circles.
fn ranks(
    nodes: &[Node],
    links: &[Link],
    paths: &[Vec<usize>],
    step: usize,
) -> Option<(Vec<usize>, Vec<bool>)> {
    let n = nodes.len();
    let mut outs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut ins = vec![0usize; n];
    for (i, l) in links.iter().enumerate().filter(|(_, l)| !l.ghost) {
        outs[l.from].push(i);
        ins[l.to] += 1;
    }
    // Depth first, from the boxes nothing points to: a link to a box that
    // is still open goes back.
    let mut back = vec![false; links.len()];
    let mut seen = vec![0u8; n];
    let starts = (0..n).filter(|i| ins[*i] == 0).chain(0..n);
    for start in starts {
        if seen[start] != 0 {
            continue;
        }
        seen[start] = 1;
        let mut stack = vec![(start, 0usize)];
        while let Some((at, next)) = stack.last_mut() {
            let Some(l) = outs[*at].get(*next).copied() else {
                seen[*at] = 2;
                stack.pop();
                continue;
            };
            *next += 1;
            let to = links[l].to;
            match seen[to] {
                0 => {
                    seen[to] = 1;
                    stack.push((to, 0));
                }
                1 => back[l] = true,
                _ => {}
            }
        }
    }
    let mut edges: Vec<(usize, usize, usize)> = Vec::new();
    for (l, back) in links.iter().zip(&back).filter(|(l, _)| !l.ghost) {
        let (a, b) = if *back {
            (l.to, l.from)
        } else {
            (l.from, l.to)
        };
        edges.push((a, b, l.len * step));
    }
    let drawn = edges.len();
    for l in links.iter().filter(|l| l.ghost) {
        edges.push((l.from, l.to, step));
        if topological(n, &edges).is_none() {
            edges.pop();
        }
    }
    let order = topological(n, &edges)?;
    let mut rank = vec![0usize; n];
    let mut from: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    let mut links_of = vec![(0usize, 0usize); n];
    for (i, (a, b, len)) in edges.iter().enumerate() {
        from[*a].push((*b, *len));
        if i < drawn {
            links_of[*a].1 += 1;
            links_of[*b].0 += 1;
        }
    }
    for &a in &order {
        for &(b, len) in &from[a] {
            rank[b] = rank[b].max(rank[a] + len);
        }
    }
    // Boxes with more links on than back go near what they point to.
    for &a in order
        .iter()
        .rev()
        .filter(|a| links_of[**a].1 > links_of[**a].0)
    {
        if let Some(r) = from[a].iter().map(|(b, len)| rank[*b] - len).min() {
            rank[a] = r;
        }
    }
    // One without links stands where its group begins.
    for a in (0..n).filter(|a| links_of[*a] == (0, 0) && from[*a].is_empty()) {
        let Some(g) = nodes[a].group else { continue };
        let first = (0..n)
            .filter(|b| links_of[*b] != (0, 0))
            .filter(|b| nodes[*b].group.is_some_and(|h| paths[h].contains(&g)))
            .map(|b| rank[b])
            .min();
        rank[a] = first.unwrap_or(rank[a]);
    }
    let least = rank.iter().min().copied()?;
    rank.iter_mut().for_each(|r| *r -= least);
    Some((rank, back))
}

/// All of `0..n` so that each edge points on, or None in a circle.
fn topological(n: usize, edges: &[(usize, usize, usize)]) -> Option<Vec<usize>> {
    let mut outs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut ins = vec![0usize; n];
    for (a, b, _) in edges {
        outs[*a].push(*b);
        ins[*b] += 1;
    }
    let mut ready: VecDeque<usize> = (0..n).filter(|i| ins[*i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    while let Some(a) = ready.pop_front() {
        out.push(a);
        for &b in &outs[a] {
            ins[b] -= 1;
            if ins[b] == 0 {
                ready.push_back(b);
            }
        }
    }
    (out.len() == n).then_some(out)
}

/// The order of the things in each rank.
struct Order<'a> {
    rows: Vec<Vec<usize>>,
    /// Neighbors in the rank before and after.
    up: Vec<Vec<usize>>,
    down: Vec<Vec<usize>>,
    paths: Vec<&'a [usize]>,
    groups: usize,
    /// Where each one is in its rank, 0 to 1.
    at: Vec<f32>,
}

impl<'a> Order<'a> {
    fn new(
        things: &[Thing],
        near: &[(usize, usize)],
        paths: &'a [Vec<usize>],
        depth: usize,
    ) -> Order<'a> {
        let n = things.len();
        let mut o = Order {
            rows: vec![Vec::new(); depth],
            up: vec![Vec::new(); n],
            down: vec![Vec::new(); n],
            paths: things
                .iter()
                .map(|t| t.group.map_or(&[][..], |g| &paths[g][..]))
                .collect(),
            groups: paths.len(),
            at: vec![0.0; n],
        };
        for (a, b) in near {
            o.down[*a].push(*b);
            o.up[*b].push(*a);
        }
        // First as one comes by them, following the links.
        let mut seen = vec![false; n];
        let mut starts: Vec<usize> = (0..n).collect();
        starts.sort_by_key(|t| things[*t].rank);
        for s in starts {
            let mut stack = vec![s];
            while let Some(t) = stack.pop() {
                if std::mem::replace(&mut seen[t], true) {
                    continue;
                }
                o.rows[things[t].rank].push(t);
                stack.extend(o.down[t].iter().rev().filter(|d| !seen[**d]));
            }
        }
        (0..depth).for_each(|r| o.place(r));
        o
    }

    fn place(&mut self, r: usize) {
        let n = self.rows[r].len() as f32;
        for (i, t) in self.rows[r].iter().enumerate() {
            self.at[*t] = (i as f32 + 0.5) / n;
        }
    }

    fn mean(&self, of: &[usize]) -> Option<f32> {
        (!of.is_empty()).then(|| of.iter().map(|t| self.at[*t]).sum::<f32>() / of.len() as f32)
    }

    /// Where each group wants to be: one place for all its ranks, so
    /// groups beside each other never change sides.
    fn group_keys(&self) -> Vec<f32> {
        let mut sums = vec![(0.0f32, 0usize); self.groups];
        for (t, path) in self.paths.iter().enumerate() {
            for (level, g) in path.iter().enumerate() {
                let outside = |o: &&usize| self.paths[**o].get(level) != Some(g);
                let all = self.up[t].iter().chain(&self.down[t]);
                let near: Vec<usize> = all.filter(outside).copied().collect();
                sums[*g].0 += self.mean(&near).unwrap_or(self.at[t]);
                sums[*g].1 += 1;
            }
        }
        sums.iter().map(|(s, n)| s / (*n).max(1) as f32).collect()
    }

    /// `items` sorted by their keys, each group in one piece.
    fn nest(&self, items: &[usize], level: usize, key: &[f32], groups: &[f32]) -> Vec<usize> {
        let mut units: Vec<(f32, usize, Vec<usize>)> = Vec::new();
        let mut of = vec![None; self.groups];
        for (i, &t) in items.iter().enumerate() {
            match self.paths[t].get(level) {
                Some(&g) => match of[g] {
                    Some(u) => {
                        let u: &mut (f32, usize, Vec<usize>) = &mut units[u];
                        u.2.push(t);
                    }
                    None => {
                        of[g] = Some(units.len());
                        units.push((groups[g], g, vec![t]));
                    }
                },
                None => units.push((key[t], self.groups + i, vec![t])),
            }
        }
        units.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let inner = |(_, tie, all): (f32, usize, Vec<usize>)| match tie < self.groups {
            true => self.nest(&all, level + 1, key, groups),
            false => all,
        };
        units.into_iter().flat_map(inner).collect()
    }

    fn sweep(&mut self) {
        let mut best: Option<(usize, Vec<Vec<usize>>)> = None;
        let depth = self.rows.len();
        for round in 0..14 {
            let groups = self.group_keys();
            for i in 0..depth {
                let r = if round % 2 == 0 { i } else { depth - 1 - i };
                let mut key = self.at.clone();
                for &t in &self.rows[r] {
                    let near = if round % 2 == 0 {
                        &self.up[t]
                    } else {
                        &self.down[t]
                    };
                    key[t] = self.mean(near).unwrap_or(self.at[t]);
                }
                self.rows[r] = self.nest(&self.rows[r], 0, &key, &groups);
                self.place(r);
            }
            let n = self.crossings();
            if best.as_ref().is_none_or(|(b, _)| n < *b) {
                best = Some((n, self.rows.clone()));
            }
            if n == 0 && round > 1 {
                break;
            }
        }
        if let Some((_, rows)) = best {
            self.rows = rows;
        }
        (0..depth).for_each(|r| self.place(r));
        // Neighbors that cross less the other way around.
        for _ in 0..4 {
            let mut better = false;
            for r in 0..depth {
                for i in 1..self.rows[r].len() {
                    let (a, b) = (self.rows[r][i - 1], self.rows[r][i]);
                    if self.paths[a] == self.paths[b] && self.pair(b, a) < self.pair(a, b) {
                        self.rows[r].swap(i - 1, i);
                        self.place(r);
                        better = true;
                    }
                }
            }
            if !better {
                break;
            }
        }
    }

    /// Crossings of the links of two neighbors, `a` before `b`.
    fn pair(&self, a: usize, b: usize) -> usize {
        let count = |a: &[usize], b: &[usize]| {
            let over = |x: &usize| b.iter().filter(|y| self.at[**y] < self.at[*x]).count();
            a.iter().map(over).sum::<usize>()
        };
        count(&self.up[a], &self.up[b]) + count(&self.down[a], &self.down[b])
    }

    fn crossings(&self) -> usize {
        let mut place = vec![0usize; self.at.len()];
        for row in &self.rows {
            for (i, t) in row.iter().enumerate() {
                place[*t] = i;
            }
        }
        let mut all = 0;
        for pair in self.rows.windows(2) {
            // Each link counts those before it that end after it.
            let mut tree = vec![0usize; pair[1].len() + 1];
            let mut so_far = 0;
            for t in &pair[0] {
                let mut ends: Vec<usize> = self.down[*t].iter().map(|d| place[*d]).collect();
                ends.sort_unstable();
                for e in &ends {
                    let (mut i, mut before) = (e + 1, 0);
                    while i > 0 {
                        before += tree[i];
                        i &= i - 1;
                    }
                    all += so_far - before;
                }
                for e in &ends {
                    let mut i = e + 1;
                    while i < tree.len() {
                        tree[i] += 1;
                        i += i & i.wrapping_neg();
                    }
                }
                so_far += ends.len();
            }
        }
        all
    }
}

struct Across {
    things: Vec<f32>,
    groups: Vec<(f32, f32)>,
}

/// Places to find, some of them tied together, and how far apart they
/// have to be.
struct Places {
    /// (left, right, distance)
    rules: Vec<(usize, usize, f32)>,
    tied: Vec<usize>,
    x: Vec<f32>,
}

impl Places {
    fn of(&self, v: usize) -> usize {
        self.tied[v]
    }

    /// The rules between what isn't tied, in an order that settles each
    /// place before the next; None when they contradict each other.
    fn sorted(&self) -> Option<Vec<(usize, usize, f32)>> {
        let mut edges: Vec<(usize, usize, usize)> = Vec::with_capacity(self.rules.len());
        for (a, b, _) in &self.rules {
            let (a, b) = (self.of(*a), self.of(*b));
            if a == b {
                return None;
            }
            edges.push((a, b, 0));
        }
        let order = topological(self.x.len(), &edges)?;
        let mut at = vec![0; order.len()];
        for (i, v) in order.iter().enumerate() {
            at[*v] = i;
        }
        let tie = |(a, b, d): &(usize, usize, f32)| (self.of(*a), self.of(*b), *d);
        let mut rules: Vec<_> = self.rules.iter().map(tie).collect();
        rules.sort_by_key(|(a, b, _)| (at[*a], at[*b]));
        Some(rules)
    }

    /// Ties places that should have the same value, if the rules allow.
    fn tie(&mut self, all: &[usize]) -> bool {
        let was = self.tied.clone();
        let to = self.of(all[0]);
        let old: Vec<usize> = all.iter().map(|v| self.of(*v)).collect();
        for t in &mut self.tied {
            if old.contains(t) {
                *t = to;
            }
        }
        if self.sorted().is_some() {
            return true;
        }
        self.tied = was;
        false
    }
}

fn across(
    things: &[Thing],
    rows: &[Vec<usize>],
    chains: &[(Vec<usize>, Option<usize>)],
    near: &[(usize, usize)],
    groups: &[Group],
    paths: &[Vec<usize>],
    space: Space,
) -> Option<Across> {
    let n = things.len();
    let (left, right) = (|g: usize| n + 2 * g, |g: usize| n + 2 * g + 1);
    let total = n + 2 * groups.len();
    let mut p = Places {
        rules: Vec::new(),
        tied: (0..total).collect(),
        x: vec![0.0; total],
    };
    let path = |t: usize| things[t].group.map_or(&[][..], |g| &paths[g][..]);
    for row in rows {
        for w in row.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (pa, pb) = (path(a), path(b));
            let k = pa.iter().zip(pb).take_while(|(x, y)| x == y).count();
            let (va, da) = pa.get(k).map_or((a, things[a].hi), |g| (right(*g), 0.0));
            let (vb, db) = pb.get(k).map_or((b, things[b].lo), |g| (left(*g), 0.0));
            let apart = match things[a].passes || things[b].passes {
                true => space.edge,
                false => space.node,
            };
            p.rules.push((va, vb, da + db + apart));
        }
        for &t in row {
            if let Some(g) = things[t].group {
                p.rules
                    .push((left(g), t, groups[g].lo.max(1.0) + things[t].lo));
                p.rules
                    .push((t, right(g), groups[g].hi.max(1.0) + things[t].hi));
            }
        }
    }
    for (g, group) in groups.iter().enumerate() {
        p.rules.push((left(g), right(g), group.cross.max(1.0)));
        if let Some(o) = group.parent {
            p.rules.push((left(o), left(g), groups[o].lo.max(1.0)));
            p.rules.push((right(g), right(o), groups[o].hi.max(1.0)));
        }
    }
    p.sorted()?;
    // A long link is one straight line between its first and last bend.
    for (chain, _) in chains {
        if chain.len() > 3 {
            p.tie(&chain[1..chain.len() - 1]);
        }
    }
    // To begin with, everything as far left as it can be.
    push(&mut p)?;
    let rounds = if n > 600 { 40 } else { 90 };
    settle(&mut p, things, near, groups, rounds)?;
    // Links that are nearly straight become straight.
    let mut bent: Vec<(f32, usize, usize)> = near
        .iter()
        .map(|(a, b)| ((p.x[p.of(*a)] - p.x[p.of(*b)]).abs(), *a, *b))
        .filter(|(d, ..)| *d < space.node * 0.8)
        .collect();
    bent.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    for (_, a, b) in bent.iter().take(500) {
        p.tie(&[*a, *b]);
    }
    settle(&mut p, things, near, groups, rounds)?;
    push(&mut p)?;
    let x: Vec<f32> = (0..total).map(|v| p.x[p.of(v)]).collect();
    // Groups close around what is in them.
    let mut tight = vec![(f32::MAX, f32::MIN); groups.len()];
    for (t, thing) in things.iter().enumerate() {
        if let Some(g) = thing.group {
            tight[g].0 = tight[g].0.min(x[t] - thing.lo - groups[g].lo);
            tight[g].1 = tight[g].1.max(x[t] + thing.hi + groups[g].hi);
        }
    }
    let mut inner_first: Vec<usize> = (0..groups.len()).collect();
    inner_first.sort_by_key(|g| std::cmp::Reverse(paths[*g].len()));
    for g in inner_first {
        let (mut a, mut z) = tight[g];
        if a > z {
            continue;
        }
        if z - a < groups[g].cross {
            let (least, most) = (x[left(g)], x[right(g)]);
            a = ((a + z - groups[g].cross) / 2.0).max(least);
            z = a + groups[g].cross;
            if z > most {
                (a, z) = (most - groups[g].cross, most);
            }
        }
        tight[g] = (a, z);
        if let Some(o) = groups[g].parent {
            tight[o].0 = tight[o].0.min(a - groups[o].lo);
            tight[o].1 = tight[o].1.max(z + groups[o].hi);
        }
    }
    Some(Across {
        things: x[..n].to_vec(),
        groups: tight,
    })
}

/// Moves places right until every rule holds.
fn push(p: &mut Places) -> Option<()> {
    for (a, b, d) in p.sorted()? {
        p.x[b] = p.x[b].max(p.x[a] + d);
    }
    Some(())
}

/// Pulls linked things together again and again, and sets the rules right
/// after each pull.
fn settle(
    p: &mut Places,
    things: &[Thing],
    near: &[(usize, usize)],
    groups: &[Group],
    rounds: usize,
) -> Option<()> {
    let rules = p.sorted()?;
    let n = things.len();
    let pairs: Vec<(usize, usize)> = near.iter().map(|(a, b)| (p.of(*a), p.of(*b))).collect();
    for _ in 0..rounds {
        let mut pull = vec![(0.0f32, 0.0f32); p.x.len()];
        for &(a, b) in pairs.iter().filter(|(a, b)| a != b) {
            pull[a] = (pull[a].0 + p.x[b], pull[a].1 + 1.0);
            pull[b] = (pull[b].0 + p.x[a], pull[b].1 + 1.0);
        }
        for (x, (sum, count)) in p.x.iter_mut().zip(pull) {
            if count > 0.0 {
                *x = *x * 0.4 + sum / count * 0.6;
            }
        }
        // The sides of a group follow what is in it.
        for g in 0..groups.len() {
            (p.x[n + 2 * g], p.x[n + 2 * g + 1]) = (f32::MAX, f32::MIN);
        }
        for (t, thing) in things.iter().enumerate() {
            let mut at = thing.group;
            let (mut a, mut z) = (p.x[p.of(t)] - thing.lo, p.x[p.of(t)] + thing.hi);
            while let Some(g) = at {
                (a, z) = (a - groups[g].lo, z + groups[g].hi);
                p.x[n + 2 * g] = p.x[n + 2 * g].min(a);
                p.x[n + 2 * g + 1] = p.x[n + 2 * g + 1].max(z);
                at = groups[g].parent;
            }
        }
        for v in &mut p.x[n..] {
            if v.abs() == f32::MAX {
                *v = 0.0;
            }
        }
        for _ in 0..16 {
            let mut most = 0.0f32;
            for (a, b, d) in &rules {
                let short = p.x[*a] + d - p.x[*b];
                if short > 0.0 {
                    p.x[*a] -= short / 2.0;
                    p.x[*b] += short / 2.0;
                    most = most.max(short);
                }
            }
            if most < 0.05 {
                break;
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(group: Option<usize>) -> Node {
        Node {
            along: 20.0,
            lo: 30.0,
            hi: 30.0,
            group,
        }
    }

    fn link(from: usize, to: usize) -> Link {
        Link {
            from,
            to,
            len: 1,
            label: None,
            ghost: false,
        }
    }

    const SPACE: Space = Space {
        rank: 40.0,
        node: 20.0,
        edge: 10.0,
    };

    fn lay_all(n: usize, links: &[(usize, usize)]) -> Laid {
        let nodes: Vec<Node> = (0..n).map(|_| node(None)).collect();
        let links: Vec<Link> = links.iter().map(|(a, b)| link(*a, *b)).collect();
        lay(&nodes, &links, &[], SPACE).expect("laid out")
    }

    #[test]
    fn a_chain_is_a_straight_line() {
        let l = lay_all(4, &[(0, 1), (1, 2), (2, 3)]);
        assert!(l.nodes.windows(2).all(|w| w[0].0 == w[1].0));
        assert!(l.nodes.windows(2).all(|w| w[1].1 - w[0].1 == 60.0));
    }

    #[test]
    fn a_parent_stands_over_the_middle_of_its_children() {
        let l = lay_all(3, &[(0, 1), (0, 2)]);
        let mid = (l.nodes[1].0 + l.nodes[2].0) / 2.0;
        assert!((l.nodes[0].0 - mid).abs() < 1.0, "{:?}", l.nodes);
        assert!((l.nodes[1].0 - l.nodes[2].0).abs() >= 79.9);
    }

    #[test]
    fn a_circle_has_one_link_back() {
        let l = lay_all(3, &[(0, 1), (1, 2), (2, 0)]);
        let back: Vec<bool> = l.routes.iter().flatten().map(|r| r.back).collect();
        assert_eq!(back, [false, false, true]);
        // It passes the rank between beside the box there.
        let r = l.routes[2].as_ref().expect("drawn");
        assert_eq!(r.stops.len(), 1);
        assert!((r.stops[0].cross - l.nodes[1].0).abs() >= 39.9);
    }

    #[test]
    fn links_that_need_not_cross_do_not() {
        // Written so that the first order crosses.
        let l = lay_all(6, &[(0, 4), (0, 5), (1, 3), (2, 3), (2, 4)]);
        let x = |i: usize| l.nodes[i].0;
        let pairs = [(0, 4), (0, 5), (1, 3), (2, 3), (2, 4)];
        for (a, b) in pairs {
            for (c, d) in pairs {
                assert!((x(a) - x(c)) * (x(b) - x(d)) >= 0.0, "{a}{b} {c}{d}");
            }
        }
    }

    #[test]
    fn groups_hold_their_boxes_and_nothing_else() {
        let pad = Group {
            start: 24.0,
            end: 10.0,
            lo: 12.0,
            hi: 12.0,
            ..Group::default()
        };
        let inner = Group {
            parent: Some(0),
            ..pad
        };
        let groups = [pad, pad, inner];
        let of = [
            Some(0),
            Some(2),
            Some(2),
            Some(1),
            Some(1),
            None,
            None,
            Some(0),
        ];
        let nodes: Vec<Node> = of.iter().map(|g| node(*g)).collect();
        let links: Vec<Link> = [
            (5, 0),
            (0, 1),
            (1, 2),
            (5, 3),
            (3, 4),
            (2, 6),
            (4, 6),
            (0, 7),
            (1, 4),
            (5, 6),
        ]
        .iter()
        .map(|(a, b)| link(*a, *b))
        .collect();
        let l = lay(&nodes, &links, &groups, SPACE).expect("laid out");
        for (g, s) in l.groups.iter().enumerate() {
            for (i, (c, a)) in l.nodes.iter().enumerate() {
                let within = of[i] == Some(g) || (g == 0 && of[i] == Some(2));
                let in_cross = c - 30.0 >= s.cross.0 && c + 30.0 <= s.cross.1;
                let in_along = a - 10.0 >= s.along.0 && a + 10.0 <= s.along.1;
                let apart = c + 30.0 <= s.cross.0
                    || c - 30.0 >= s.cross.1
                    || a + 10.0 <= s.along.0
                    || a - 10.0 >= s.along.1;
                assert!(if within { in_cross && in_along } else { apart }, "{g} {i}");
            }
        }
    }

    #[test]
    fn any_graph_is_laid_out_without_overlaps() {
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        for round in 0..60 {
            let n = 2 + next(24);
            let g = next(4);
            let groups: Vec<Group> = (0..g)
                .map(|i| Group {
                    parent: (i > 0 && next(2) == 0).then(|| next(i)),
                    start: 20.0,
                    end: 8.0,
                    lo: 8.0,
                    hi: 8.0,
                    along: 60.0,
                    cross: 90.0,
                })
                .collect();
            let nodes: Vec<Node> = (0..n)
                .map(|_| node((g > 0 && next(2) == 0).then(|| next(g))))
                .collect();
            let links: Vec<Link> = (0..next(2 * n) + 1)
                .map(|_| (next(n), next(n)))
                .filter(|(a, b)| a != b)
                .collect::<Vec<_>>()
                .into_iter()
                .map(|(a, b)| Link {
                    label: (next(4) == 0).then_some((14.0, 2.0, 40.0)),
                    ghost: next(9) == 0,
                    ..link(a, b)
                })
                .collect();
            let l = lay(&nodes, &links, &groups, SPACE).expect("laid out");
            for (i, a) in l.nodes.iter().enumerate() {
                for b in &l.nodes[..i] {
                    let clear = (a.0 - b.0).abs() >= 79.0 || (a.1 - b.1).abs() >= 39.0;
                    assert!(clear, "round {round}: {a:?} {b:?}");
                }
            }
            let again = lay(&nodes, &links, &groups, SPACE).expect("laid out");
            assert_eq!(l.nodes, again.nodes, "the same picture every time");
        }
    }
}
