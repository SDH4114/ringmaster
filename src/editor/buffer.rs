//! The text of one file: lines, edits made of (range, new text) pieces
//! applied together (one per cursor), and undo/redo of whole edits.
//! Positions are (line, column in chars).

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }
}

/// One replacement: the text between `start` and `end` becomes `text`.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub start: Pos,
    pub end: Pos,
    pub text: String,
}

/// An applied replacement, by char offsets into the whole text (a line
/// break counts as one char): `at` before the edit (`old_at`) and after
/// the earlier pieces of the same edit moved it (`new_at`).
#[derive(Clone, Debug)]
struct Done {
    old_at: usize,
    new_at: usize,
    removed: String,
    inserted: String,
}

/// What made an undo step, for merging typing into one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Typing,
    Deleting,
    Other,
}

#[derive(Clone, Debug)]
struct Step {
    pieces: Vec<Vec<Done>>,
    /// Cursors (as pairs of positions) before and after, given back by
    /// undo and redo.
    before: Vec<(Pos, Pos)>,
    after: Vec<(Pos, Pos)>,
    kind: Kind,
    at: Instant,
    id: u64,
}

#[derive(Clone, Debug)]
pub struct Buffer {
    pub lines: Vec<String>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    next_id: u64,
    /// The undo step the file on disk matches (0 = none made yet).
    saved_id: u64,
    /// Bumped on every change (for caches).
    pub version: u64,
    /// The first line any change since the caller last looked touched.
    pub dirty_from: usize,
}

/// Typing within this long of the last keystroke joins its undo step.
const MERGE: Duration = Duration::from_millis(1200);

impl Buffer {
    pub fn new(text: &str) -> Buffer {
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        Buffer {
            lines,
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: 1,
            saved_id: 0,
            version: 0,
            dirty_from: 0,
        }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", String::as_str)
    }

    pub fn line_len(&self, i: usize) -> usize {
        self.line(i).chars().count()
    }

    pub fn last(&self) -> Pos {
        let l = self.lines.len() - 1;
        Pos::new(l, self.line_len(l))
    }

    /// `p` kept inside the text.
    pub fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len() - 1);
        Pos::new(line, p.col.min(self.line_len(line)))
    }

    pub fn char_at(&self, p: Pos) -> Option<char> {
        let line = self.lines.get(p.line)?;
        match line.chars().nth(p.col) {
            Some(c) => Some(c),
            None if p.line + 1 < self.lines.len() => Some('\n'),
            None => None,
        }
    }

    pub fn char_before(&self, p: Pos) -> Option<char> {
        if p.col > 0 {
            self.lines.get(p.line)?.chars().nth(p.col - 1)
        } else if p.line > 0 {
            Some('\n')
        } else {
            None
        }
    }

    /// The text between two positions (in either order).
    pub fn slice(&self, a: Pos, b: Pos) -> String {
        let (a, b) = (self.clamp(a.min(b)), self.clamp(a.max(b)));
        if a.line == b.line {
            return self.lines[a.line]
                .chars()
                .skip(a.col)
                .take(b.col - a.col)
                .collect();
        }
        let mut out: String = self.lines[a.line].chars().skip(a.col).collect();
        for l in a.line + 1..b.line {
            out.push('\n');
            out.push_str(&self.lines[l]);
        }
        out.push('\n');
        out.extend(self.lines[b.line].chars().take(b.col));
        out
    }

    /// Char offset of each line's start.
    fn starts(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.lines.len());
        let mut at = 0;
        for l in &self.lines {
            out.push(at);
            at += l.chars().count() + 1;
        }
        out
    }

    fn offset_in(starts: &[usize], p: Pos) -> usize {
        starts[p.line] + p.col
    }

    fn pos_in(starts: &[usize], offset: usize) -> Pos {
        let line = match starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        Pos::new(line, offset - starts[line])
    }

    pub fn offset(&self, p: Pos) -> usize {
        Self::offset_in(&self.starts(), self.clamp(p))
    }

    pub fn pos(&self, offset: usize) -> Pos {
        let starts = self.starts();
        let total = starts.last().copied().unwrap_or(0) + self.line_len(self.lines.len() - 1);
        Self::pos_in(&starts, offset.min(total))
    }

    /// Replaces one range, no undo. Returns where the new text ends.
    fn replace(&mut self, start: Pos, end: Pos, text: &str) -> Pos {
        let (start, end) = (self.clamp(start), self.clamp(end));
        let head: String = self.lines[start.line].chars().take(start.col).collect();
        let tail: String = self.lines[end.line].chars().skip(end.col).collect();
        let mut new: Vec<String> = text.split('\n').map(str::to_string).collect();
        let last = new.len() - 1;
        let end_col = new[last].chars().count() + if last == 0 { start.col } else { 0 };
        new[0].insert_str(0, &head);
        new[last].push_str(&tail);
        self.lines.splice(start.line..=end.line, new);
        self.version += 1;
        self.dirty_from = self.dirty_from.min(start.line);
        Pos::new(start.line + last, end_col)
    }

    /// Applies `edits` (sorted, not overlapping) as one change. Returns
    /// each edit's (start, end of its new text) after the change.
    fn apply(&mut self, edits: &[Edit]) -> (Vec<Done>, Vec<(Pos, Pos)>) {
        let starts = self.starts();
        let mut done = Vec::with_capacity(edits.len());
        let mut shift: isize = 0;
        for e in edits {
            let (s, t) = (self.clamp(e.start), self.clamp(e.end));
            let old_at = Self::offset_in(&starts, s);
            let old_end = Self::offset_in(&starts, t);
            let removed = self.slice(s, t);
            let new_at = (old_at as isize + shift) as usize;
            shift += e.text.chars().count() as isize - (old_end - old_at) as isize;
            done.push(Done {
                old_at,
                new_at,
                removed,
                inserted: e.text.clone(),
            });
        }
        // Back to front: earlier ranges keep their positions.
        for e in edits.iter().rev() {
            self.replace(e.start, e.end, &e.text);
        }
        let starts = self.starts();
        let ranges = done
            .iter()
            .map(|d| {
                (
                    Self::pos_in(&starts, d.new_at),
                    Self::pos_in(&starts, d.new_at + d.inserted.chars().count()),
                )
            })
            .collect();
        (done, ranges)
    }

    /// Makes an undoable change: `edits` sorted by position, not
    /// overlapping. `before` are the cursors to give back on undo. Returns
    /// where each edit's new text is now (start, end).
    pub fn edit(&mut self, edits: &[Edit], before: Vec<(Pos, Pos)>, kind: Kind) -> Vec<(Pos, Pos)> {
        let (done, ranges) = self.apply(edits);
        self.redo.clear();
        let now = Instant::now();
        let merge = kind != Kind::Other
            && self.undo.last().is_some_and(|s| {
                s.kind == kind && now.duration_since(s.at) < MERGE && s.id != self.saved_id
            });
        if merge && let Some(s) = self.undo.last_mut() {
            s.pieces.push(done);
            s.at = now;
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.undo.push(Step {
                pieces: vec![done],
                before,
                after: Vec::new(),
                kind,
                at: now,
                id,
            });
        }
        ranges
    }

    /// Ends the current step (the next edit starts a new one), noting the
    /// cursors after it for redo.
    pub fn seal(&mut self, after: Vec<(Pos, Pos)>) {
        if let Some(s) = self.undo.last_mut() {
            s.after = after;
        }
    }

    /// Stops typing from joining the last step (a cursor moved).
    pub fn break_merge(&mut self) {
        if let Some(s) = self.undo.last_mut() {
            s.kind = Kind::Other;
        }
    }

    fn unapply(&mut self, pieces: &[Done]) {
        let starts = self.starts();
        let spans: Vec<(Pos, Pos, String)> = pieces
            .iter()
            .map(|d| {
                (
                    Self::pos_in(&starts, d.new_at),
                    Self::pos_in(&starts, d.new_at + d.inserted.chars().count()),
                    d.removed.clone(),
                )
            })
            .collect();
        for (s, e, t) in spans.into_iter().rev() {
            self.replace(s, e, &t);
        }
    }

    fn reapply(&mut self, pieces: &[Done]) {
        let starts = self.starts();
        let spans: Vec<(Pos, Pos, String)> = pieces
            .iter()
            .map(|d| {
                (
                    Self::pos_in(&starts, d.old_at),
                    Self::pos_in(&starts, d.old_at + d.removed.chars().count()),
                    d.inserted.clone(),
                )
            })
            .collect();
        for (s, e, t) in spans.into_iter().rev() {
            self.replace(s, e, &t);
        }
    }

    /// Undoes the last step; returns the cursors from before it.
    pub fn undo(&mut self) -> Option<Vec<(Pos, Pos)>> {
        let step = self.undo.pop()?;
        for p in step.pieces.iter().rev() {
            self.unapply(p);
        }
        let before = step.before.clone();
        self.redo.push(step);
        Some(before)
    }

    /// Redoes the last undone step; returns the cursors after it.
    pub fn redo(&mut self) -> Option<Vec<(Pos, Pos)>> {
        let step = self.redo.pop()?;
        for p in &step.pieces {
            self.reapply(p);
        }
        let after = step.after.clone();
        self.undo.push(step);
        Some(after)
    }

    pub fn modified(&self) -> bool {
        self.undo.last().map_or(0, |s| s.id) != self.saved_id
    }

    pub fn mark_saved(&mut self) {
        self.saved_id = self.undo.last().map_or(0, |s| s.id);
        self.break_merge();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(s: (usize, usize), e: (usize, usize), t: &str) -> Edit {
        Edit {
            start: Pos::new(s.0, s.1),
            end: Pos::new(e.0, e.1),
            text: t.into(),
        }
    }

    #[test]
    fn edits_lines_and_reports_new_ranges() {
        let mut b = Buffer::new("hello\nworld");
        let r = b.edit(&[ed((0, 5), (0, 5), "!\nnew")], vec![], Kind::Other);
        assert_eq!(b.text(), "hello!\nnew\nworld");
        assert_eq!(r, vec![(Pos::new(0, 5), Pos::new(1, 3))]);
        // Two cursors at once: positions of the later one move.
        let r = b.edit(
            &[ed((0, 0), (0, 0), "> "), ed((2, 0), (2, 5), "earth")],
            vec![],
            Kind::Other,
        );
        assert_eq!(b.text(), "> hello!\nnew\nearth");
        assert_eq!(r[1], (Pos::new(2, 0), Pos::new(2, 5)));
        // Joining lines.
        b.edit(&[ed((0, 8), (1, 0), " ")], vec![], Kind::Other);
        assert_eq!(b.text(), "> hello! new\nearth");
    }

    #[test]
    fn multi_line_edits_shift_later_ones() {
        let mut b = Buffer::new("a\nb\nc");
        let r = b.edit(
            &[ed((0, 1), (0, 1), "1\n2"), ed((2, 1), (2, 1), "!")],
            vec![],
            Kind::Other,
        );
        assert_eq!(b.text(), "a1\n2\nb\nc!");
        assert_eq!(r[1], (Pos::new(3, 1), Pos::new(3, 2)));
    }

    #[test]
    fn undo_and_redo_whole_steps() {
        let mut b = Buffer::new("abc");
        let c = |l, c| (Pos::new(l, c), Pos::new(l, c));
        b.edit(&[ed((0, 3), (0, 3), "d")], vec![c(0, 3)], Kind::Typing);
        b.edit(&[ed((0, 4), (0, 4), "e")], vec![c(0, 4)], Kind::Typing);
        b.seal(vec![c(0, 5)]);
        assert_eq!(b.text(), "abcde");
        assert_eq!(b.undo(), Some(vec![c(0, 3)]), "typing is one step");
        assert_eq!(b.text(), "abc");
        assert_eq!(b.redo(), Some(vec![c(0, 5)]));
        assert_eq!(b.text(), "abcde");
        // Multi-cursor, multi-line, then undo.
        b.edit(
            &[ed((0, 0), (0, 1), "X\nY"), ed((0, 4), (0, 5), "")],
            vec![],
            Kind::Other,
        );
        assert_eq!(b.text(), "X\nYbcd");
        b.undo();
        assert_eq!(b.text(), "abcde");
        b.redo();
        assert_eq!(b.text(), "X\nYbcd");
        assert!(b.undo().is_some() && b.undo().is_some() && b.undo().is_none());
        assert_eq!(b.text(), "abc");
    }

    #[test]
    fn modified_follows_saves_and_undo() {
        let mut b = Buffer::new("x");
        assert!(!b.modified());
        b.edit(&[ed((0, 1), (0, 1), "y")], vec![], Kind::Typing);
        assert!(b.modified());
        b.mark_saved();
        assert!(!b.modified());
        b.edit(&[ed((0, 2), (0, 2), "z")], vec![], Kind::Typing);
        assert!(b.modified(), "typing after a save is a new step");
        b.undo();
        assert!(!b.modified(), "back to what is saved");
        b.undo();
        assert!(b.modified());
    }

    #[test]
    fn slices_offsets_and_chars() {
        let b = Buffer::new("привет\nмир");
        assert_eq!(b.slice(Pos::new(0, 3), Pos::new(1, 1)), "вет\nм");
        assert_eq!(b.offset(Pos::new(1, 2)), 9);
        assert_eq!(b.pos(9), Pos::new(1, 2));
        assert_eq!(b.char_at(Pos::new(0, 6)), Some('\n'));
        assert_eq!(b.char_before(Pos::new(1, 0)), Some('\n'));
        assert_eq!(b.clamp(Pos::new(9, 9)), Pos::new(1, 3));
    }
}
