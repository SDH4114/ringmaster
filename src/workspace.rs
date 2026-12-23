//! Spaces and tabs of one window (like herdr-app): a window holds spaces,
//! a space holds tabs, a tab holds a split layout of panes. Only one tab
//! is shown; its state lives in the window itself (so the rest of Ringmaster
//! works on "the current tab" directly) and every other tab is parked
//! here. Pure bookkeeping, generic over the parked state, tested.

pub type TabId = u64;
pub type SpaceId = u64;

#[derive(Debug)]
pub struct Space {
    pub id: SpaceId,
    /// Set by the user; None = named after its folder.
    pub name: Option<String>,
    /// The tab to show when switching to this space.
    pub last: TabId,
    /// A worktree space is grouped under the space it was made from.
    pub parent: Option<SpaceId>,
    /// An SSH target: its tabs and splits run there.
    pub machine: Option<String>,
    /// The space preset it was opened from (`open_space:<name>`).
    pub preset: Option<String>,
    /// Its folder, remembered for when no terminal is open in it (a space
    /// is a project folder and stays until closed).
    pub dir: Option<std::path::PathBuf>,
    /// Its terminals are hidden in the sidebar (the row is folded).
    pub collapsed: bool,
    /// Its agents' news makes no notification, toast or sound (the
    /// activity list and badges still show it).
    pub muted: bool,
    /// Kept first in the sidebar, and its worktree out of any cleanup. A
    /// grouped space stands on its own while it is pinned.
    pub pinned: bool,
    /// Put to sleep: the record of its tabs (`archive::sleeping`), which
    /// open again when it wakes.
    pub asleep: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

impl Space {
    pub fn folder(&self, pane_cwd: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
        self.dir.clone().or(pane_cwd)
    }

    /// The space it is listed under.
    pub fn group(&self) -> Option<SpaceId> {
        self.parent.filter(|_| !self.pinned)
    }
}

#[derive(Debug)]
pub struct Tab<T> {
    pub id: TabId,
    pub space: SpaceId,
    /// None for the shown tab (its state is in the window).
    pub state: Option<T>,
}

#[derive(Debug)]
pub struct Book<T> {
    /// Sidebar order.
    pub spaces: Vec<Space>,
    /// Tab order (a space's tabs keep their relative order).
    pub tabs: Vec<Tab<T>>,
    pub current: TabId,
    next_id: u64,
}

impl<T> Book<T> {
    /// One space with one (shown) tab.
    pub fn new() -> Book<T> {
        Book {
            spaces: vec![Space {
                id: 1,
                name: None,
                last: 2,
                parent: None,
                machine: None,
                preset: None,
                dir: None,
                collapsed: false,
                muted: false,
                pinned: false,
                asleep: None,
                env: Default::default(),
            }],
            tabs: vec![Tab {
                id: 2,
                space: 1,
                state: None,
            }],
            current: 2,
            next_id: 3,
        }
    }

    fn fresh(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn current_space(&self) -> SpaceId {
        self.tab(self.current).map_or(0, |t| t.space)
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab<T>> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    /// Tabs of a space, in order.
    pub fn tabs_of(&self, space: SpaceId) -> Vec<TabId> {
        self.tabs
            .iter()
            .filter(|t| t.space == space)
            .map(|t| t.id)
            .collect()
    }

    /// Parked states (every tab but the shown one).
    pub fn parked(&self) -> impl Iterator<Item = (TabId, &T)> {
        self.tabs
            .iter()
            .filter_map(|t| t.state.as_ref().map(|s| (t.id, s)))
    }

    pub fn parked_mut(&mut self) -> impl Iterator<Item = (TabId, &mut T)> {
        self.tabs
            .iter_mut()
            .filter_map(|t| t.state.as_mut().map(|s| (t.id, s)))
    }

    /// Shows tab `to`: `park` (the shown tab's state) goes into its slot
    /// and `to`'s state comes back. None (and `park` is dropped back via
    /// Err) if `to` doesn't exist or is already shown.
    pub fn switch(&mut self, to: TabId, park: T) -> Result<T, T> {
        if to == self.current || self.tab(to).is_none() {
            return Err(park);
        }
        let cur = self.current;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == cur) {
            t.state = Some(park);
        }
        let tab = self.tabs.iter_mut().find(|t| t.id == to).expect("checked");
        let state = tab.state.take().expect("parked tabs have a state");
        let space = tab.space;
        self.current = to;
        if let Some(s) = self.space_mut(space) {
            s.last = to;
        }
        Ok(state)
    }

    /// Adds a tab to `space` (after the shown tab if it's in that space,
    /// else at the space's end) holding `state`, without showing it.
    pub fn insert(&mut self, space: SpaceId, state: T) -> TabId {
        let id = self.fresh();
        let at = if self.current_space() == space {
            self.tabs
                .iter()
                .position(|t| t.id == self.current)
                .map(|i| i + 1)
        } else {
            self.tabs
                .iter()
                .rposition(|t| t.space == space)
                .map(|i| i + 1)
        }
        .unwrap_or(self.tabs.len());
        self.tabs.insert(
            at,
            Tab {
                id,
                space,
                state: Some(state),
            },
        );
        id
    }

    /// A new space after the current one, with one tab holding `state`
    /// (not shown yet).
    pub fn insert_space(&mut self, name: Option<String>, state: T) -> (SpaceId, TabId) {
        let sid = self.fresh();
        let cur = self.current_space();
        let at = self
            .spaces
            .iter()
            .position(|s| s.id == cur)
            .map_or(self.spaces.len(), |i| i + 1);
        self.spaces.insert(
            at,
            Space {
                id: sid,
                name,
                last: 0,
                parent: None,
                machine: None,
                preset: None,
                dir: None,
                collapsed: false,
                muted: false,
                pinned: false,
                asleep: None,
                env: Default::default(),
            },
        );
        let tid = self.insert(sid, state);
        if let Some(s) = self.space_mut(sid) {
            s.last = tid;
        }
        // Never among the pinned ones.
        if self.spaces.iter().any(|s| s.pinned) {
            self.arrange();
        }
        (sid, tid)
    }

    /// A new space grouped under `parent` (after it and its other
    /// children), with one tab holding `state` (not shown yet).
    pub fn insert_space_under(
        &mut self,
        parent: SpaceId,
        name: Option<String>,
        state: T,
    ) -> (SpaceId, TabId) {
        let sid = self.fresh();
        let at = self
            .spaces
            .iter()
            .rposition(|s| s.id == parent || s.group() == Some(parent))
            .map_or(self.spaces.len(), |i| i + 1);
        self.spaces.insert(
            at,
            Space {
                id: sid,
                name,
                last: 0,
                parent: Some(parent),
                machine: None,
                preset: None,
                dir: None,
                collapsed: false,
                muted: false,
                pinned: false,
                asleep: None,
                env: Default::default(),
            },
        );
        let tid = self.insert(sid, state);
        if let Some(s) = self.space_mut(sid) {
            s.last = tid;
        }
        // Never among the pinned ones.
        if self.spaces.iter().any(|s| s.pinned) {
            self.arrange();
        }
        (sid, tid)
    }

    /// Removes the shown tab. Returns the tab to show next and its state:
    /// a neighbor in the same space, else the last-used tab of a
    /// neighboring space. None if it was the window's last tab. Empty
    /// spaces go away.
    pub fn remove_current(&mut self) -> Option<(TabId, T)> {
        let space = self.current_space();
        let i = self.tabs.iter().position(|t| t.id == self.current)?;
        let siblings = self.tabs_of(space);
        let me = siblings
            .iter()
            .position(|t| *t == self.current)
            .unwrap_or(0);
        let next_in_space = siblings
            .get(me + 1)
            .or_else(|| me.checked_sub(1).and_then(|j| siblings.get(j)))
            .copied();
        let next = next_in_space.or_else(|| {
            let si = self.spaces.iter().position(|s| s.id == space)?;
            let other = self
                .spaces
                .get(si + 1)
                .or_else(|| si.checked_sub(1).and_then(|j| self.spaces.get(j)))?;
            let last = other.last;
            if self.tab(last).is_some_and(|t| t.space == other.id) {
                Some(last)
            } else {
                self.tabs_of(other.id).first().copied()
            }
        })?;
        self.tabs.remove(i);
        if self.tabs_of(space).is_empty() {
            self.drop_space(space);
        }
        let tab = self.tabs.iter_mut().find(|t| t.id == next)?;
        let state = tab.state.take()?;
        let nspace = tab.space;
        self.current = next;
        if let Some(s) = self.space_mut(nspace) {
            s.last = next;
        }
        Some((next, state))
    }

    /// Removes a parked tab and returns its state (and whether its space
    /// became empty and went away).
    pub fn remove_parked(&mut self, id: TabId) -> Option<T> {
        if id == self.current {
            return None;
        }
        let i = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(i);
        if self.tabs_of(tab.space).is_empty() {
            self.drop_space(tab.space);
        } else if let Some(first) = self.tabs_of(tab.space).first().copied()
            && self.space(tab.space).is_some_and(|s| s.last == id)
            && let Some(s) = self.space_mut(tab.space)
        {
            s.last = first;
        }
        tab.state
    }

    /// Forgets an empty space; its grouped spaces stay, ungrouped.
    fn drop_space(&mut self, id: SpaceId) {
        self.spaces.retain(|s| s.id != id);
        for s in &mut self.spaces {
            if s.parent == Some(id) {
                s.parent = None;
            }
        }
    }

    /// Pinned spaces first, every group right after its space; else the
    /// order stays.
    pub fn arrange(&mut self) {
        let mut roots: Vec<SpaceId> = Vec::new();
        for pinned in [true, false] {
            let its = |s: &&Space| s.group().is_none() && s.pinned == pinned;
            roots.extend(self.spaces.iter().filter(its).map(|s| s.id));
        }
        let place = |s: &Space| {
            let top = s.group().unwrap_or(s.id);
            let at = roots.iter().position(|r| *r == top);
            (at.unwrap_or(roots.len()), s.group().is_some())
        };
        self.spaces.sort_by_key(place);
    }

    /// Whether it is among the pinned ones at the top: pinned, or in the
    /// group of one that is.
    pub fn at_top(&self, s: &Space) -> bool {
        s.pinned
            || s.group()
                .and_then(|g| self.space(g))
                .is_some_and(|g| g.pinned)
    }

    /// One that is pinned now stands last among the pinned ones, one that
    /// isn't any more first among the others.
    pub fn pin_space(&mut self, id: SpaceId, on: bool) {
        if let Some(s) = self.space_mut(id) {
            s.pinned = on;
            self.arrange();
        }
    }

    /// A row dragged before `before`, or to the list's end: above a pinned
    /// space it is pinned too, below the first one that isn't it is not.
    pub fn drag_space(&mut self, id: SpaceId, before: Option<SpaceId>) -> bool {
        let Some(me) = self.space(id) else {
            return false;
        };
        if before == Some(id) {
            return false;
        }
        if me.group().is_none() {
            let was = me.pinned;
            let rest = self.spaces.iter();
            let rest: Vec<&Space> = rest.filter(|s| s.group().is_none() && s.id != id).collect();
            let pins = rest.iter().take_while(|s| s.pinned).count();
            let at = before.and_then(|b| rest.iter().position(|s| s.id == b));
            let at = at.unwrap_or(rest.len());
            // Right below the last pinned one both make sense: it stays
            // what it is. With nothing pinned nothing gets pinned.
            let on = at < pins || at == pins && was;
            if on != was {
                if let Some(s) = self.space_mut(id) {
                    s.pinned = on;
                }
                self.move_space_to(id, before);
                self.arrange();
                return true;
            }
        }
        self.move_space_to(id, before)
    }

    /// Moves the shown tab `delta` places within its space.
    pub fn move_current(&mut self, delta: isize) -> bool {
        let space = self.current_space();
        let order = self.tabs_of(space);
        let me = order.iter().position(|t| *t == self.current).unwrap_or(0);
        let to = (me as isize + delta).clamp(0, order.len() as isize - 1) as usize;
        if to == me {
            return false;
        }
        let from_i = self
            .tabs
            .iter()
            .position(|t| t.id == self.current)
            .expect("shown");
        let tab = self.tabs.remove(from_i);
        let target = order[to];
        let ti = self
            .tabs
            .iter()
            .position(|t| t.id == target)
            .expect("sibling");
        let at = if to > me { ti + 1 } else { ti };
        self.tabs.insert(at, tab);
        true
    }

    /// Moves a space `delta` places in the sidebar.
    pub fn move_space(&mut self, id: SpaceId, delta: isize) -> bool {
        let Some(me) = self.space(id) else {
            return false;
        };
        // Among those it can stand beside, with what is under it.
        let beside = |s: &&Space| s.group() == me.group() && s.pinned == me.pinned;
        let list: Vec<SpaceId> = self.spaces.iter().filter(beside).map(|s| s.id).collect();
        let i = list.iter().position(|s| *s == id).unwrap_or(0) as isize;
        let to = (i + delta).clamp(0, list.len() as isize - 1);
        if to == i {
            return false;
        }
        let before = list.get(if to > i { to + 1 } else { to } as usize);
        let moved = self.move_space_to(id, before.copied());
        self.arrange();
        moved
    }

    /// Moves tab `id` within its space to just before `before` (a tab of
    /// the same space), or to the space's end.
    pub fn move_tab(&mut self, id: TabId, before: Option<TabId>) -> bool {
        let Some(space) = self.tab(id).map(|t| t.space) else {
            return false;
        };
        if before == Some(id)
            || before.is_some_and(|b| self.tab(b).is_none_or(|t| t.space != space))
        {
            return false;
        }
        let order = self.tabs_of(space);
        let i = self.tabs.iter().position(|t| t.id == id).expect("found");
        let tab = self.tabs.remove(i);
        let at = match before {
            Some(b) => self.tabs.iter().position(|t| t.id == b).expect("checked"),
            None => self
                .tabs
                .iter()
                .rposition(|t| t.space == space)
                .map_or(i, |j| j + 1),
        };
        self.tabs.insert(at, tab);
        self.tabs_of(space) != order
    }

    /// Moves a space to just before `before` (or to the end). A space
    /// moves with the worktree spaces grouped under it; a grouped space
    /// moves only among its siblings (`before` = another of them, or None
    /// for the group's end).
    pub fn move_space_to(&mut self, id: SpaceId, before: Option<SpaceId>) -> bool {
        let Some(me) = self.space(id) else {
            return false;
        };
        let parent = me.group();
        if before == Some(id) {
            return false;
        }
        if let Some(b) = before {
            match self.space(b) {
                Some(s) if s.group() == parent => {}
                _ => return false,
            }
        }
        let order: Vec<SpaceId> = self.spaces.iter().map(|s| s.id).collect();
        // The block that moves: the space and, for a top-level one, its
        // children.
        let mut block = Vec::new();
        let mut rest = Vec::new();
        for s in self.spaces.drain(..) {
            if s.id == id || (parent.is_none() && s.group() == Some(id)) {
                block.push(s);
            } else {
                rest.push(s);
            }
        }
        let at = match (before, parent) {
            (Some(b), _) => rest.iter().position(|s| s.id == b).expect("checked"),
            (None, None) => rest.len(),
            (None, Some(p)) => rest
                .iter()
                .rposition(|s| s.id == p || s.group() == Some(p))
                .map_or(rest.len(), |j| j + 1),
        };
        let tail = rest.split_off(at);
        rest.extend(block);
        rest.extend(tail);
        self.spaces = rest;
        self.spaces.iter().map(|s| s.id).collect::<Vec<_>>() != order
    }

    /// The tab a space shows (its last used one).
    pub fn space_tab(&self, space: SpaceId) -> Option<TabId> {
        let s = self.space(space)?;
        if self.tab(s.last).is_some_and(|t| t.space == space) {
            Some(s.last)
        } else {
            self.tabs_of(space).first().copied()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_folder_is_independent_of_terminal_cd() {
        let mut book: Book<()> = Book::new();
        book.spaces[0].dir = Some("/project".into());
        assert_eq!(
            book.spaces[0].folder(Some("/project/src".into())),
            Some("/project".into())
        );
        assert_eq!(book.spaces[0].folder(None), Some("/project".into()));
        book.spaces[0].dir = None;
        assert_eq!(
            book.spaces[0].folder(Some("/legacy".into())),
            Some("/legacy".into())
        );
    }

    #[test]
    fn tabs_and_spaces() {
        let mut b: Book<&str> = Book::new();
        let s1 = b.current_space();
        let t1 = b.current;
        // A second tab in the same space, then show it.
        let t2 = b.insert(s1, "t2");
        assert_eq!(b.tabs_of(s1), vec![t1, t2]);
        assert_eq!(b.switch(t2, "t1"), Ok("t2"));
        assert_eq!(b.current, t2);
        assert_eq!(b.parked().map(|(_, s)| *s).collect::<Vec<_>>(), ["t1"]);
        // A new space; its first tab.
        let (s2, t3) = b.insert_space(Some("api".into()), "t3");
        assert_eq!(b.switch(t3, "t2"), Ok("t3"));
        assert_eq!(b.current_space(), s2);
        assert_eq!(b.space_tab(s1), Some(t2), "space 1 shows its last tab");
        assert_eq!(
            b.spaces.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![s1, s2]
        );
        // Closing the only tab of space 2 goes to space 1 and drops space 2.
        let (next, state) = b.remove_current().unwrap();
        assert_eq!((next, state), (t2, "t2"));
        assert_eq!(b.spaces.len(), 1);
        // Moving and closing within a space.
        assert!(b.move_current(-1));
        assert_eq!(b.tabs_of(s1), vec![t2, t1]);
        assert!(!b.move_current(-1));
        assert_eq!(b.remove_current().unwrap(), (t1, "t1"));
        assert!(b.remove_current().is_none(), "the last tab");
        assert_eq!(b.switch(999, "x"), Err("x"));
    }

    #[test]
    fn worktree_spaces_group_under_their_parent() {
        let mut b: Book<u8> = Book::new();
        let s1 = b.current_space();
        let (s2, _) = b.insert_space(None, 2);
        let (c1, t1) = b.insert_space_under(s1, Some("feat".into()), 3);
        let (c2, _) = b.insert_space_under(s1, None, 4);
        let order: Vec<u64> = b.spaces.iter().map(|s| s.id).collect();
        assert_eq!(
            order,
            vec![s1, c1, c2, s2],
            "children right after the parent"
        );
        assert_eq!(b.space(c1).unwrap().parent, Some(s1));
        // The parent going away leaves its children as plain spaces.
        assert_eq!(b.switch(t1, 1), Ok(3));
        let first = b.tabs_of(s1)[0];
        assert_eq!(b.remove_parked(first), Some(1));
        assert!(b.space(s1).is_none());
        assert_eq!(b.space(c1).unwrap().parent, None);
    }

    #[test]
    fn remove_parked_keeps_space_last_valid() {
        let mut b: Book<u8> = Book::new();
        let s = b.current_space();
        let t2 = b.insert(s, 2);
        let t3 = b.insert(s, 3);
        assert_eq!(b.tabs_of(s), vec![b.current, t3, t2], "after the shown tab");
        assert_eq!(b.remove_parked(t3), Some(3));
        assert_eq!(b.remove_parked(b.current), None);
        assert_eq!(b.space_tab(s), Some(b.current));
        let (s2, t4) = b.insert_space(None, 4);
        assert_eq!(b.remove_parked(t4), Some(4));
        assert!(b.space(s2).is_none(), "empty space removed");
        assert!(b.move_space(s, 1) || b.spaces.len() == 1);
    }

    #[test]
    fn tabs_move_before_another_or_to_the_end() {
        let mut b: Book<u8> = Book::new();
        let s = b.current_space();
        let t1 = b.current;
        let t2 = b.insert(s, 2);
        let t3 = b.insert(s, 3);
        assert_eq!(b.tabs_of(s), vec![t1, t3, t2]);
        assert!(b.move_tab(t2, Some(t1)));
        assert_eq!(b.tabs_of(s), vec![t2, t1, t3]);
        assert!(b.move_tab(t2, None));
        assert_eq!(b.tabs_of(s), vec![t1, t3, t2]);
        assert!(!b.move_tab(t2, None), "already last");
        let (_, t4) = b.insert_space(None, 4);
        assert!(!b.move_tab(t1, Some(t4)), "not across spaces");
    }

    #[test]
    fn spaces_move_with_their_worktrees() {
        let mut b: Book<u8> = Book::new();
        let s1 = b.current_space();
        let (c1, _) = b.insert_space_under(s1, None, 1);
        let (s2, _) = b.insert_space(None, 2);
        let (s3, _) = b.insert_space(None, 3);
        let ids = |b: &Book<u8>| b.spaces.iter().map(|s| s.id).collect::<Vec<_>>();
        // insert_space goes after the current space (s1).
        assert_eq!(ids(&b), vec![s1, s3, s2, c1]);
        // A child moved to its group's end lands right after its parent.
        assert!(b.move_space_to(c1, None));
        assert_eq!(ids(&b), vec![s1, c1, s3, s2]);
        assert!(b.move_space_to(s2, Some(s3)));
        assert!(b.move_space_to(s1, None));
        assert_eq!(ids(&b), vec![s2, s3, s1, c1], "the child comes along");
        assert!(b.move_space_to(s1, Some(s2)));
        assert_eq!(ids(&b), vec![s1, c1, s2, s3]);
        assert!(!b.move_space_to(c1, Some(s3)), "a child stays in its group");
        assert!(!b.move_space_to(s2, Some(c1)), "not into a group");
        assert!(!b.move_space_to(s2, Some(s2)));
    }

    #[test]
    fn pinned_spaces_stand_first() {
        let mut b: Book<u8> = Book::new();
        let a = b.current_space();
        let (a1, _) = b.insert_space_under(a, None, 1);
        let (a2, _) = b.insert_space_under(a, None, 2);
        let (d, _) = b.insert_space(None, 3);
        let (c, _) = b.insert_space(None, 4);
        let ids = |b: &Book<u8>| b.spaces.iter().map(|s| s.id).collect::<Vec<_>>();
        let pins = |b: &Book<u8>| b.spaces.iter().filter(|s| s.pinned).count();
        assert_eq!(ids(&b), [a, c, d, a1, a2]);
        // A worktree's space leaves its group while it is pinned.
        b.pin_space(a1, true);
        b.pin_space(d, true);
        assert_eq!(ids(&b), [a1, d, a, a2, c]);
        assert_eq!(b.space(a1).unwrap().group(), None);
        b.pin_space(a1, false);
        assert_eq!(ids(&b), [d, a, a1, a2, c]);
        // Dragged above a pinned one it is pinned with its group, below
        // the others not any more.
        assert!(b.drag_space(a, Some(d)));
        assert_eq!((ids(&b), pins(&b)), (vec![a, a1, a2, d, c], 2));
        assert!(b.at_top(b.space(a1).unwrap()) && !b.at_top(b.space(c).unwrap()));
        // Between the two lists it stays what it is.
        assert!(b.drag_space(a, Some(c)));
        assert_eq!((ids(&b), pins(&b)), (vec![d, a, a1, a2, c], 2));
        assert!(!b.drag_space(c, Some(c)));
        assert!(b.drag_space(a, None));
        assert_eq!((ids(&b), pins(&b)), (vec![d, c, a, a1, a2], 1));
        // Children are dragged in their group only.
        assert!(!b.drag_space(a1, Some(d)));
        assert!(b.drag_space(a1, None));
        assert_eq!(ids(&b), [d, c, a, a2, a1]);
        // Up and down stop at the end of the list it is in.
        assert!(!b.move_space(d, 1) && !b.move_space(c, -1));
        assert!(b.move_space(c, 1));
        assert_eq!(ids(&b), [d, a, a2, a1, c]);
        // A new one is never put among them.
        let t = b.space_tab(d).unwrap();
        b.switch(t, 0).unwrap();
        let (e, _) = b.insert_space(None, 5);
        assert_eq!(ids(&b)[..2], [d, e]);
        b.pin_space(d, false);
        assert_eq!((ids(&b)[0], pins(&b)), (d, 0));
    }
}
