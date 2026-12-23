//! Saving in the editor: ⌘S (with a formatter when it is on), autosave,
//! the settings of both and the buttons of the status row. What may be
//! written over is decided by `Doc::save` and `Doc::autosave` in edit.rs.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime};

use super::buffer::{Edit, Kind, Pos};
use super::edit::{Doc, Editor, Prompt, Sel};
use super::format::{self, Fail, Fit, Job, Tools};
use crate::config::{Config, EDITOR_AUTOSAVE};

/// "delay" saves this long after the last change.
const QUIET: Duration = Duration::from_secs(1);
/// How often a formatter at work is looked at.
const LOOK: Duration = Duration::from_millis(25);
/// How long the second click on Format counts.
const ARMED: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Autosave {
    #[default]
    Off,
    /// When the pane loses the focus or another file is shown.
    Focus,
    /// A second after the last change.
    Delay,
}

const ALL: [Autosave; 3] = [Autosave::Off, Autosave::Focus, Autosave::Delay];

impl Autosave {
    fn of(value: &str) -> Autosave {
        let i = EDITOR_AUTOSAVE.iter().position(|v| *v == value);
        ALL[i.unwrap_or(0)]
    }

    fn value(self) -> &'static str {
        EDITOR_AUTOSAVE[self as usize]
    }

    fn next(self) -> Autosave {
        ALL[(self as usize + 1) % ALL.len()]
    }

    /// On the button.
    fn label(self) -> &'static str {
        match self {
            Autosave::Off => "○ Autosave",
            Autosave::Focus => "● Autosave: Focus",
            Autosave::Delay => "● Autosave: 1 s",
        }
    }

    fn words(self) -> &'static str {
        match self {
            Autosave::Off => "Autosave is off: ⌘S saves",
            Autosave::Focus => "Autosave: when you leave the file or the pane",
            Autosave::Delay => "Autosave: a second after you stop typing",
        }
    }
}

/// The person's settings the editor goes by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub autosave: Autosave,
    pub format_on_save: bool,
    pub formatters: BTreeMap<String, String>,
}

impl Prefs {
    pub fn of(c: &Config) -> Prefs {
        Prefs {
            autosave: Autosave::of(&c.editor_autosave),
            format_on_save: c.editor_format_on_save,
            formatters: c.formatters.clone(),
        }
    }
}

/// Reads config.toml again when it changed.
#[derive(Default)]
pub struct PrefsFile {
    seen: Option<SystemTime>,
}

impl PrefsFile {
    /// None: as before (also while the file can't be read as settings).
    pub fn fresh(&mut self) -> Option<Prefs> {
        let path = crate::config::config_dir().join("config.toml");
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
        if self.seen == Some(mtime) {
            return None;
        }
        self.seen = Some(mtime);
        let text = std::fs::read_to_string(&path).ok()?;
        toml::from_str::<Config>(&text).ok().map(|c| Prefs::of(&c))
    }
}

/// What autosave knows of a doc.
#[derive(Default)]
pub struct Quiet {
    /// The text as last seen, and since when.
    version: u64,
    since: Option<Instant>,
    /// The text autosave last tried to write.
    tried: Option<u64>,
    /// Why it couldn't, said already.
    said: Option<String>,
}

/// A formatter at work on a doc.
struct Work {
    doc: u64,
    version: u64,
    name: String,
    /// Save afterwards.
    save: bool,
    job: Job,
}

/// The editor's part of all this.
#[derive(Default)]
pub struct Saving {
    pub prefs: Prefs,
    pub tools: Tools,
    work: Vec<Work>,
    /// A setting to write to config.toml: key and TOML value.
    pub set: Option<(&'static str, String)>,
    /// Format was clicked while formatting is off.
    armed: Option<Instant>,
    /// Why a project's files stay as they are, said already.
    said: Option<String>,
}

impl Saving {
    /// The settings as config.toml has them now. A click that isn't written
    /// yet counts more: the file is read again once it is.
    pub fn take(&mut self, prefs: Prefs) {
        if self.set.is_none() {
            self.prefs = prefs;
        }
    }
}

/// A button of the status row: its words and the command it runs.
pub struct Button {
    pub label: &'static str,
    pub id: &'static str,
}

impl Doc {
    /// The formatter's text instead of this one: only what differs changes,
    /// as one step for undo. The cursors and the view stay with their
    /// text. False: it was the same.
    pub fn reformat(&mut self, new: &str) -> bool {
        let old = self.buf.text();
        let changes = format::changes(&old, new);
        if changes.is_empty() {
            return false;
        }
        let starts = |lines: &[String]| -> Vec<usize> {
            let mut at = 0;
            let mut out = Vec::with_capacity(lines.len());
            for l in lines {
                out.push(at);
                at += l.chars().count() + 1;
            }
            out
        };
        let place = |starts: &[usize], at: usize| {
            let line = starts.partition_point(|s| *s <= at).saturating_sub(1);
            Pos::new(line, at - starts[line])
        };
        let before = starts(&self.buf.lines);
        let edits: Vec<Edit> = changes
            .iter()
            .map(|c| Edit {
                start: place(&before, c.start),
                end: place(&before, c.end),
                text: c.text.clone(),
            })
            .collect();
        let pairs: Vec<(Pos, Pos)> = self.sels.iter().map(|s| (s.anchor, s.head)).collect();
        self.buf.edit(&edits, pairs.clone(), Kind::Other);
        let chars: Vec<char> = old.chars().collect();
        let after = starts(&self.buf.lines);
        let to = |p: Pos| {
            let at = (before[p.line] + p.col).min(chars.len());
            place(&after, format::moved(&chars, &changes, at))
        };
        // The main cursor stays in its row of the window; when it is out of
        // sight, the first line does.
        let main = self.sels[self.primary].head.line;
        self.top = match main.checked_sub(self.top) {
            Some(row) => to(self.sels[self.primary].head).line.saturating_sub(row),
            None => to(Pos::new(self.top.min(before.len() - 1), 0)).line,
        };
        self.sels = pairs
            .into_iter()
            .map(|(a, h)| Sel {
                anchor: to(a),
                head: to(h),
                goal: None,
            })
            .collect();
        self.normalize();
        let pairs = self.sels.iter().map(|s| (s.anchor, s.head)).collect();
        self.buf.seal(pairs);
        true
    }
}

impl Editor {
    fn fit(&self, doc: usize) -> Option<Fit> {
        format::fits(
            &self.saving.prefs.formatters,
            self.docs[doc].path.as_deref()?,
        )
    }

    /// ⌘S.
    pub(super) fn save(&mut self) {
        if self.doc_ref().path.is_none() {
            self.prompt = Some(Prompt::SaveAs(super::edit::Field::default()));
            return;
        }
        // Like Zed: trailing whitespace off (not in Markdown, where two
        // spaces break a line) and a newline at the end. A rename first, so
        // the new name's language decides.
        let cur = self.cur;
        let d = self.doc();
        d.follow_rename();
        let markdown = d.lang.name == "Markdown";
        d.tidy(!markdown, true);
        // A save that would only ask doesn't wait for the formatter.
        if self.saving.prefs.format_on_save
            && !self.docs[cur].would_ask()
            && let Some(fit) = self.fit(cur)
            && !self.saving.tools.lacks(&fit)
        {
            self.start(cur, fit, true);
            return;
        }
        self.write(cur, None);
    }

    /// Writes a doc and says how it went.
    fn write(&mut self, doc: usize, note: Option<String>) {
        let note = note.map_or(String::new(), |n| format!(" · not formatted: {n}"));
        let d = &mut self.docs[doc];
        match d.save() {
            // The name after a rename it followed.
            Ok(()) => {
                d.quiet.said = None;
                let name = d.name();
                self.say(format!("Saved {name}{note}"));
            }
            Err(e) => self.say(format!("Not saved: {e}")),
        }
    }

    // --- Formatting ------------------------------------------------------

    fn start(&mut self, doc: usize, fit: Fit, save: bool) {
        let d = &self.docs[doc];
        let Some(path) = d.path.clone() else { return };
        let (id, version) = (d.id, d.buf.version);
        // The same again: it is at work already.
        if let Some(w) = self.saving.work.iter_mut().find(|w| w.doc == id)
            && w.version == version
        {
            w.save |= save;
            return;
        }
        self.saving.work.retain(|w| w.doc != id);
        let name = fit.name();
        let text = d.buf.text();
        let job = self.saving.tools.start(fit, &path, text);
        self.say(format!("Formatting with {name}…"));
        self.saving.work.push(Work {
            doc: id,
            version,
            name,
            save,
            job,
        });
    }

    /// Format File: only formats, ⌘S saves.
    pub(super) fn format_now(&mut self) {
        if self.doc_ref().path.is_none() {
            self.say("Save the file first: its name says which formatter fits");
            return;
        }
        self.doc().follow_rename();
        let Some(fit) = self.fit(self.cur) else {
            let name = self.doc_ref().name();
            self.say(format!(
                "No formatter for {name}: add one under [formatters] in config.toml"
            ));
            return;
        };
        let name = fit.name();
        if self.saving.tools.lacks(&fit) {
            self.say(format!("{name} isn't installed"));
            return;
        }
        // Known formatters run once the person turned formatting on.
        if fit.known && !self.saving.prefs.format_on_save {
            if !self.saving.armed.is_some_and(|at| at.elapsed() < ARMED) {
                self.saving.armed = Some(Instant::now());
                self.say(format!(
                    "Format again turns on Format on Save and runs {name}"
                ));
                return;
            }
            self.set_format_on_save(true);
        }
        self.start(self.cur, fit, false);
    }

    fn finish(&mut self, w: Work, answer: Result<String, Fail>) {
        let Some(i) = self.docs.iter().position(|d| d.id == w.doc) else {
            return;
        };
        let d = &mut self.docs[i];
        let why = match answer {
            _ if d.buf.version != w.version => Some(Fail::Failed("the text changed".into())),
            Ok(text) => {
                let changed = d.reformat(&text);
                if !w.save {
                    self.say(match changed {
                        true => format!("Formatted with {}", w.name),
                        false => "Already formatted".into(),
                    });
                }
                None
            }
            Err(e) => Some(e),
        };
        if !w.save {
            if let Some(e) = why {
                self.say(format!("Not formatted: {}", e.why()));
            }
            return;
        }
        let note = why.and_then(|e| match e {
            // Said once, not with every save.
            Fail::Missing(s) | Fail::Project(s) => {
                let new = self.saving.said.as_ref() != Some(&s);
                self.saving.said = Some(s.clone());
                new.then_some(s)
            }
            Fail::Failed(s) => Some(s),
        });
        self.write(i, note);
    }

    // --- Autosave --------------------------------------------------------

    /// Writes a changed doc by itself, if nothing speaks against it.
    fn autosave(&mut self, doc: usize) {
        let leaving = self.saving.prefs.autosave == Autosave::Focus;
        let d = &mut self.docs[doc];
        d.quiet.tried = Some(d.buf.version);
        // ⌘S is about to write it.
        let waits = self.saving.work.iter().any(|w| w.doc == d.id && w.save);
        if !d.buf.modified() || waits {
            return;
        }
        match d.autosave(leaving) {
            Ok(()) => {
                d.quiet.said = None;
                d.quiet.tried = Some(d.buf.version);
            }
            Err(e) => {
                let e = format!("Not autosaved: {e}");
                if d.quiet.said.as_ref() != Some(&e) {
                    d.quiet.said = Some(e.clone());
                    self.say(e);
                }
            }
        }
    }

    /// The pane lost the focus.
    pub fn left(&mut self) {
        if self.saving.prefs.autosave == Autosave::Focus {
            for i in 0..self.docs.len() {
                self.autosave(i);
            }
        }
    }

    /// Another file is about to be shown.
    pub(super) fn leaving_doc(&mut self) {
        if self.saving.prefs.autosave == Autosave::Focus {
            self.autosave(self.cur);
        }
    }

    /// Before closing docs: what waits for a formatter is saved as it is,
    /// and with autosave on the rest too.
    pub(super) fn settle(&mut self, docs: std::ops::Range<usize>) {
        for i in docs {
            let id = self.docs[i].id;
            let at = self.saving.work.iter().position(|w| w.doc == id);
            if let Some(w) = at.map(|at| self.saving.work.remove(at))
                && w.save
            {
                self.write(i, Some("closed before it was done".into()));
            }
            if self.saving.prefs.autosave != Autosave::Off {
                self.autosave(i);
            }
        }
    }

    /// What happens by itself: formatters that are done, autosave after a
    /// pause.
    pub fn tick(&mut self, now: Instant) {
        let mut i = 0;
        while i < self.saving.work.len() {
            match self.saving.work[i].job.answer() {
                Some(answer) => {
                    let w = self.saving.work.remove(i);
                    self.finish(w, answer);
                }
                None => i += 1,
            }
        }
        for i in 0..self.docs.len() {
            let d = &mut self.docs[i];
            if d.buf.version != d.quiet.version {
                d.quiet.version = d.buf.version;
                d.quiet.since = Some(now);
            }
            if self.due(i).is_some_and(|at| at <= now) {
                self.autosave(i);
            }
        }
        if self.saving.prefs.format_on_save && self.fit(self.cur).is_some() {
            self.saving.tools.ask();
        }
    }

    /// When autosave writes this doc.
    fn due(&self, doc: usize) -> Option<Instant> {
        let d = &self.docs[doc];
        let on = self.saving.prefs.autosave == Autosave::Delay;
        (on && d.buf.modified() && d.quiet.tried != Some(d.buf.version))
            .then(|| d.quiet.since.map(|t| t + QUIET))
            .flatten()
    }

    /// How long `tick` can wait at most.
    pub fn wake(&self, now: Instant) -> Option<Duration> {
        let work = (!self.saving.work.is_empty()).then_some(LOOK);
        let due = (0..self.docs.len())
            .filter_map(|i| self.due(i))
            .map(|at| at.saturating_duration_since(now));
        due.chain(work).min()
    }

    // --- Settings and buttons --------------------------------------------

    pub(super) fn next_autosave(&mut self) {
        let next = self.saving.prefs.autosave.next();
        self.saving.prefs.autosave = next;
        self.saving.set = Some(("editor_autosave", format!("\"{}\"", next.value())));
        self.say(next.words());
    }

    pub(super) fn set_format_on_save(&mut self, on: bool) {
        self.saving.prefs.format_on_save = on;
        self.saving.set = Some(("editor_format_on_save", on.to_string()));
        self.say(match on {
            true => "Format on Save is on: ⌘S formats, autosave doesn't",
            false => "Format on Save is off",
        });
    }

    /// The state of a command that is a switch, for the palette.
    pub(super) fn state_of(&self, id: &str) -> Option<&'static str> {
        match id {
            "autosave" => Some(match self.saving.prefs.autosave {
                Autosave::Off => "off",
                Autosave::Focus => "on leaving",
                Autosave::Delay => "after 1 s",
            }),
            "format_on_save" => Some(match self.saving.prefs.format_on_save {
                true => "on",
                false => "off",
            }),
            _ => None,
        }
    }

    /// The status row's buttons, the most needed first.
    pub fn buttons(&mut self) -> Vec<Button> {
        let mut out = Vec::new();
        if self.doc_ref().buf.modified() {
            out.push(Button {
                label: "Save",
                id: "save",
            });
        }
        if let Some(fit) = self.fit(self.cur)
            && !self.saving.tools.lacks(&fit)
        {
            out.push(Button {
                label: "Format",
                id: "format",
            });
        }
        out.push(Button {
            label: self.saving.prefs.autosave.label(),
            id: "autosave",
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::edit::{Clipboard, Pick};
    use super::super::format::tests::{program, scratch};
    use super::super::keys::{K, Key, MouseKind, m};
    use super::*;
    use std::path::{Path, PathBuf};

    struct NoClip;
    impl Clipboard for NoClip {
        fn get(&mut self) -> String {
            String::new()
        }
        fn set(&mut self, _: &str) {}
    }

    fn ed(dir: &Path, files: &[&PathBuf], autosave: Autosave) -> Editor {
        let docs = files.iter().map(|f| Doc::open(f).unwrap()).collect();
        let mut e = Editor::new(docs, dir.to_path_buf(), Box::new(NoClip));
        e.saving.prefs.autosave = autosave;
        e
    }

    fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let f = dir.join(name);
        std::fs::write(&f, text).unwrap();
        f
    }

    fn disk(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    fn press(e: &mut Editor, key: K, mods: u8) {
        let text = None;
        e.key(&Key { key, mods, text });
    }

    fn said(e: &Editor) -> String {
        e.message().unwrap_or_default().to_string()
    }

    /// Lets a pause pass.
    fn pause(e: &mut Editor) {
        let now = Instant::now();
        e.tick(now);
        e.tick(now + QUIET);
    }

    /// Lets the formatters finish.
    fn work(e: &mut Editor) {
        for _ in 0..1200 {
            e.tick(Instant::now());
            if e.saving.work.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("still at work");
    }

    #[test]
    fn a_pause_saves_the_text_as_it_is() {
        let dir = scratch("delay");
        let f = file(&dir, "a.txt", "one\n");
        let mut e = ed(&dir, &[&f], Autosave::Delay);
        let now = Instant::now();
        e.tick(now);
        assert_eq!(e.wake(now), None, "nothing to do");
        e.doc().type_text("x  ");
        e.tick(now);
        assert_eq!(e.wake(now), Some(QUIET));
        // Typing goes on: the pause starts over.
        e.doc().type_text("y  ");
        let later = now + Duration::from_millis(900);
        e.tick(later);
        e.tick(now + QUIET);
        assert_eq!(disk(&f), "one\n");
        e.tick(later + QUIET);
        assert_eq!(disk(&f), "x  y  one\n", "nothing trimmed");
        assert!(!e.doc_ref().buf.modified());
        assert_eq!(e.wake(later + QUIET), None);
        assert_eq!(said(&e), "", "it says nothing when all is well");
        // Undo is saved too and can be redone.
        e.doc().undo();
        pause(&mut e);
        assert!(disk(&f).ends_with("one\n") && disk(&f) != "x  y  one\n");
        assert!(e.doc().redo());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn off_and_focus_dont_save_after_a_pause() {
        let dir = scratch("off");
        let f = file(&dir, "a.txt", "one\n");
        for mode in [Autosave::Off, Autosave::Focus] {
            let mut e = ed(&dir, &[&f], mode);
            e.doc().type_text("x");
            pause(&mut e);
            assert_eq!(disk(&f), "one\n");
        }
        let mut e = ed(&dir, &[&f], Autosave::Off);
        e.doc().type_text("x");
        e.left();
        assert_eq!(disk(&f), "one\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn leaving_the_pane_or_the_file_saves_without_the_line_being_typed() {
        let dir = scratch("focus");
        let (a, b) = (
            file(&dir, "a.txt", "1  \n2  \n"),
            file(&dir, "b.txt", "b\n"),
        );
        let mut e = ed(&dir, &[&a, &b], Autosave::Focus);
        e.doc().sels = vec![Sel::at(Pos::new(1, 1))];
        e.doc().type_text("x");
        e.left();
        assert_eq!(disk(&a), "1\n2x  \n");
        e.doc().type_text("y");
        e.run_command("next_file");
        assert_eq!(disk(&a), "1\n2xy  \n");
        assert_eq!(e.cur, 1);
        e.doc().type_text("z");
        e.show(&a, None);
        assert_eq!(disk(&b), "zb\n");
        // Closing and quitting don't ask about what can be saved.
        e.doc().type_text("w");
        press(&mut e, K::Char('w'), m::CTRL | m::SHIFT);
        assert_eq!(e.docs.len(), 1);
        assert!(disk(&a).contains('w'));
        e.doc().type_text("q");
        press(&mut e, K::Char('q'), m::CTRL);
        assert!(e.quit && disk(&b).contains('q'));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn autosave_never_writes_over_what_changed_on_disk() {
        let dir = scratch("changed");
        let f = file(&dir, "a.txt", "one\n");
        let mut e = ed(&dir, &[&f], Autosave::Delay);
        // Another file in its place, as agents write them.
        file(&dir, "new", "theirs\n");
        std::fs::rename(dir.join("new"), &f).unwrap();
        e.doc().type_text("x");
        pause(&mut e);
        assert_eq!(disk(&f), "theirs\n");
        assert!(said(&e).contains("Not autosaved: a.txt changed on disk"));
        // Said once, also when typing goes on.
        e.message = None;
        e.doc().type_text("y");
        pause(&mut e);
        e.left();
        assert_eq!((said(&e).as_str(), disk(&f).as_str()), ("", "theirs\n"));
        // It didn't answer for the person: the first ⌘S still asks...
        e.run_command("save");
        assert!(said(&e).contains("⌘S again replaces it"), "{}", said(&e));
        // ... and that question isn't a yes for autosave.
        e.doc().type_text("z");
        pause(&mut e);
        assert_eq!(disk(&f), "theirs\n");
        e.run_command("save");
        assert_eq!(disk(&f), "xyzone\n");
        // From then on it goes on by itself.
        e.doc().type_text("!");
        pause(&mut e);
        assert_eq!(disk(&f), "xyz!one\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn autosave_makes_no_file_nobody_named_or_somebody_deleted() {
        let dir = scratch("gone");
        let f = file(&dir, "a.txt", "one\n");
        let mut e = ed(&dir, &[&f], Autosave::Delay);
        std::fs::remove_file(&f).unwrap();
        e.doc().type_text("x");
        pause(&mut e);
        e.left();
        assert!(!f.exists());
        assert!(said(&e).contains("moved or deleted"), "{}", said(&e));
        // Moved to another folder: neither there nor here.
        let g = file(&dir, "g.txt", "g\n");
        let mut e = ed(&dir, &[&g], Autosave::Focus);
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::rename(&g, dir.join("sub/g.txt")).unwrap();
        e.doc().type_text("x");
        e.left();
        assert!(!g.exists());
        assert_eq!(disk(&dir.join("sub/g.txt")), "g\n");
        // Somebody made the file a new doc is named after.
        let n = dir.join("n.txt");
        let mut e = ed(&dir, &[&n], Autosave::Focus);
        e.doc().type_text("mine");
        file(&dir, "n.txt", "theirs\n");
        e.left();
        assert_eq!(disk(&n), "theirs\n");
        // Without a name there is nothing to write to, and no prompt.
        let before = std::fs::read_dir(&dir).unwrap().count();
        let mut e = ed(&dir, &[], Autosave::Delay);
        e.doc().type_text("x");
        pause(&mut e);
        assert!(said(&e).contains("no name yet") && e.prompt.is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_behind_a_link_is_looked_at_too() {
        let dir = scratch("linked");
        let real = file(&dir, "real.txt", "one\n");
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut e = ed(&dir, &[&link], Autosave::Focus);
        e.doc().type_text("x");
        e.left();
        assert_eq!(disk(&real), "xone\n");
        file(&dir, "new", "theirs\n");
        std::fs::rename(dir.join("new"), &real).unwrap();
        e.doc().type_text("y");
        e.left();
        assert_eq!(disk(&real), "theirs\n");
        e.run_command("save");
        assert_eq!(disk(&real), "theirs\n", "⌘S asks as for any file");
        e.run_command("save");
        assert_eq!(disk(&real), "xyone\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_read_only_file_is_left_to_the_person() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("readonly");
        let f = file(&dir, "a.txt", "one\n");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o444)).unwrap();
        let mut e = ed(&dir, &[&f], Autosave::Focus);
        e.doc().type_text("x");
        e.left();
        assert_eq!(disk(&f), "one\n");
        assert!(said(&e).contains("read-only"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reformat_is_one_step_and_keeps_the_place() {
        let mut d = Doc::new(None, "a\nb\nfn x(){\nlet y=1;\n}\n");
        d.top = 2;
        d.sels = vec![Sel {
            anchor: Pos::new(3, 4),
            head: Pos::new(3, 5),
            goal: None,
        }];
        let new = "a\n\n\nb\nfn x() {\n    let y = 1;\n}\n";
        assert!(d.reformat(new));
        assert_eq!(d.buf.text(), new);
        let s = d.sels[0];
        assert_eq!(d.buf.slice(s.start(), s.end()), "y");
        assert_eq!((s.head.line, d.top), (5, 4), "in the same row as before");
        assert!(!d.reformat(new));
        d.undo();
        assert_eq!(d.buf.text(), "a\nb\nfn x(){\nlet y=1;\n}\n");
        assert_eq!(d.sels[0].head, Pos::new(3, 5));
        d.redo();
        assert_eq!(d.buf.text(), new);
        // Two cursors and a view scrolled away from them.
        let long = "x=1\n".repeat(100);
        let mut d = Doc::new(None, &long);
        d.sels = vec![Sel::at(Pos::new(0, 3)), Sel::at(Pos::new(1, 3))];
        d.top = 50;
        assert!(d.reformat(&format!("\n\n{}", "x = 1\n".repeat(100))));
        assert_eq!(d.top, 52);
        let heads: Vec<Pos> = d.sels.iter().map(|s| s.head).collect();
        assert_eq!(heads, [Pos::new(2, 5), Pos::new(3, 5)]);
    }

    fn with_formatter(dir: &Path, script: &str) -> (Editor, PathBuf) {
        program(&dir.join("bin"), "fmt", script);
        let f = file(dir, "a.txt", "one\n");
        let mut e = ed(dir, &[&f], Autosave::Off);
        e.saving.prefs.formatters = [("*.txt".to_string(), "fmt".to_string())].into();
        e.saving.tools = Tools::at(&format!("{}:/usr/bin:/bin", dir.join("bin").display()));
        (e, f)
    }

    #[test]
    fn save_formats_first_when_that_is_on() {
        let dir = scratch("onsave");
        let (mut e, f) = with_formatter(&dir, "tr a-z A-Z");
        e.doc().type_text("x");
        e.run_command("save");
        assert_eq!(disk(&f), "xone\n", "off: saved as it is");
        e.saving.prefs.format_on_save = true;
        e.doc().type_text("y");
        e.run_command("save");
        assert_eq!(e.wake(Instant::now()), Some(LOOK));
        work(&mut e);
        assert_eq!(disk(&f), "XYONE\n");
        assert_eq!(said(&e), "Saved a.txt");
        assert!(!e.doc_ref().buf.modified());
        e.doc().undo();
        assert_eq!(e.doc_ref().buf.text(), "xyone\n", "one step");
        // Autosave doesn't format.
        e.saving.prefs.autosave = Autosave::Delay;
        pause(&mut e);
        assert_eq!(disk(&f), "xyone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failing_formatter_changes_nothing_but_the_file_is_saved() {
        let dir = scratch("failing");
        let (mut e, f) = with_formatter(&dir, "echo 'line 1: bad' >&2; exit 1");
        e.saving.prefs.format_on_save = true;
        e.doc().type_text("x");
        e.run_command("save");
        work(&mut e);
        assert_eq!(disk(&f), "xone\n");
        assert_eq!(said(&e), "Saved a.txt · not formatted: fmt: line 1: bad");
        e.run_command("format");
        work(&mut e);
        assert_eq!(said(&e), "Not formatted: fmt: line 1: bad");
        assert_eq!(e.doc_ref().buf.text(), "xone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn typing_while_it_formats_wins() {
        let dir = scratch("typing");
        let (mut e, f) = with_formatter(&dir, "sleep 0.2; tr a-z A-Z");
        e.saving.prefs.format_on_save = true;
        e.doc().type_text("x");
        e.run_command("save");
        e.doc().type_text("y");
        work(&mut e);
        assert_eq!(disk(&f), "xyone\n");
        assert!(said(&e).contains("the text changed"), "{}", said(&e));
        // Quitting doesn't wait for it, and loses nothing.
        e.doc().type_text("z");
        e.run_command("save");
        press(&mut e, K::Char('q'), m::CTRL);
        assert!(e.quit);
        assert_eq!(disk(&f), "xyzone\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_that_must_ask_asks_at_once() {
        let dir = scratch("asks");
        let (mut e, f) = with_formatter(&dir, "tr a-z A-Z");
        e.saving.prefs.format_on_save = true;
        file(&dir, "new", "theirs\n");
        std::fs::rename(dir.join("new"), &f).unwrap();
        e.doc().type_text("x");
        e.run_command("save");
        assert!(said(&e).contains("⌘S again"), "{}", said(&e));
        assert!(e.saving.work.is_empty());
        e.run_command("save");
        work(&mut e);
        assert_eq!(disk(&f), "XONE\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn known_formatters_wait_for_a_yes() {
        let dir = scratch("known");
        let f = file(&dir, "a.rs", "fn a(){}\n");
        let mut e = ed(&dir, &[&f], Autosave::Off);
        e.saving.tools = Tools::at(&format!("{}:/usr/bin:/bin", dir.display()));
        // Not installed: no button.
        assert!(e.buttons().iter().all(|b| b.id != "format"));
        program(&dir, "rustfmt", "echo formatted");
        e.saving.tools = Tools::at(&format!("{}:/usr/bin:/bin", dir.display()));
        assert!(e.buttons().iter().any(|b| b.id == "format"));
        e.run_command("format");
        assert!(e.saving.work.is_empty() && e.saving.set.is_none());
        assert!(said(&e).contains("rustfmt"), "{}", said(&e));
        e.run_command("format");
        let set = e.saving.set.take();
        assert_eq!(set, Some(("editor_format_on_save", "true".into())));
        work(&mut e);
        assert_eq!(e.doc_ref().buf.text(), "formatted\n");
        assert_eq!(disk(&f), "fn a(){}\n", "Format alone doesn't save");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clicks_and_the_palette_reach_the_same_commands() {
        let dir = scratch("clicks");
        let f = file(&dir, "a.txt", "one\n");
        let mut e = ed(&dir, &[&f], Autosave::Off);
        e.doc().type_text("x");
        let mut screen = super::super::screen::Screen::default();
        let mut click = |e: &mut Editor, id: &str| {
            screen.frame(e, 90, 10);
            let at = e.buttons.iter().find(|b| b.1 == id).unwrap().0.start;
            e.mouse(MouseKind::Press, at, 9, 0);
            e.mouse(MouseKind::Release, at, 9, 0);
        };
        click(&mut e, "save");
        assert_eq!(disk(&f), "xone\n");
        for (mode, value) in [
            (Autosave::Focus, "\"focus\""),
            (Autosave::Delay, "\"delay\""),
            (Autosave::Off, "\"off\""),
        ] {
            click(&mut e, "autosave");
            assert_eq!(e.saving.prefs.autosave, mode);
            let set = e.saving.set.take();
            assert_eq!(set, Some(("editor_autosave", value.to_string())));
        }
        // The file as it was before a click doesn't take the click back.
        click(&mut e, "autosave");
        e.saving.take(Prefs::default());
        assert_eq!(e.saving.prefs.autosave, Autosave::Focus);
        e.saving.set = None;
        e.saving.take(Prefs::default());
        assert_eq!(e.saving.prefs.autosave, Autosave::Off);
        let items = e.finder_items("autosave", Pick::Commands);
        assert_eq!(items[0].detail, "off");
        for name in ["Format File", "Format on Save", "Editor Settings"] {
            let items = e.finder_items(name, Pick::Commands);
            assert!(items[0].label.starts_with(name), "{}", items[0].label);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `RING_SNAPSHOT_DIR=dir cargo test editor`: the status row as
    /// Ringmaster draws it.
    #[test]
    fn the_buttons_as_a_picture() {
        use crate::engine::grid::{CursorShape, Term};
        use crate::engine::layout::Rect;
        use crate::engine::render::{DrawOptions, Renderer};
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).unwrap();
        let theme = crate::config::Theme::builtin("ringmaster").unwrap();
        for (name, cols, mode) in [
            ("editor_wide", 100, Autosave::Delay),
            ("editor_narrow", 34, Autosave::Focus),
        ] {
            let text = "fn main() {\n    println!(\"hello\");\n}\n";
            let doc = Doc::new(Some("/tmp/main.rs".into()), text);
            let mut e = Editor::new(vec![doc], "/tmp".into(), Box::new(NoClip));
            e.saving.prefs.autosave = mode;
            e.doc().type_text("// ");
            let rows = 8;
            let frame = super::super::screen::Screen::default().frame(&mut e, cols, rows);
            let mut term = Term::new(cols, rows, 100);
            crate::engine::parser::Parser::new().advance(&mut term, &frame);
            let (w, h) = (cols * r.cell_w, rows * r.cell_h);
            let mut buf = vec![0u32; w * h];
            let opts = DrawOptions {
                theme: &theme,
                cursor_shape: CursorShape::Bar,
                focused: true,
                opacity: 1.0,
                bold_is_bright: false,
                matches: &[],
                current_match: None,
                cursor_blink_off: false,
                ligatures: false,
                link: None,
            };
            let mut picture = crate::engine::scene::Frame::pixels(&mut buf, w, h);
            r.draw(&mut picture, Rect { x: 0, y: 0, w, h }, &term, &opts);
            crate::chrome::tests::snapshot(name, &buf, w, h);
        }
    }

    #[test]
    fn settings_become_prefs() {
        let c: Config = toml::from_str(
            "editor_autosave = \"delay\"\neditor_format_on_save = true\n\
             [formatters]\n\"*.rs\" = \"rustfmt\"\n",
        )
        .unwrap();
        let p = Prefs::of(&c);
        assert_eq!(p.autosave, Autosave::Delay);
        assert!(p.format_on_save && p.formatters["*.rs"] == "rustfmt");
        assert_eq!(Prefs::of(&Config::default()), Prefs::default());
        assert_eq!(Autosave::of("nonsense"), Autosave::Off);
    }
}
