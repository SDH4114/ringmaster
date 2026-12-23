// Pinned spaces, and cleaning up worktrees by rules, in the window. Part
// of main.rs.

impl App {
    /// Keeps the current space first in the sidebar, or not any more.
    fn toggle_space_pin(&mut self) {
        let Some(w) = win!(self).filter(|w| !w.empty) else {
            return;
        };
        let sid = w.book.current_space();
        let on = w.book.space(sid).is_some_and(|s| !s.pinned);
        w.book.pin_space(sid, on);
        let label = w.space_label(sid);
        let title = ["Space unpinned", "Space pinned"][usize::from(on)];
        // Whatever looks for worktrees to remove reads it from there.
        self.sync_projects(true);
        self.push_toast(title.into(), label, "done", None);
    }
}
