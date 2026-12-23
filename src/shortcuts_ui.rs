// Settings > Shortcuts in the window: its keys, the mouse, and writing what a
// person changes. Included by main.rs.

use shortcuts::view::Hit as KeysHit;
use shortcuts::{Change, Recording};

/// The commands and their keys, as the files have them now.
struct Shortcuts {
    rows: Vec<shortcuts::Row>,
    /// What is wrong in the files.
    problem: Option<String>,
}

impl App {
    /// Takes over the settings of another terminal: shows what would change,
    /// and writes exactly that after a yes.
    fn import_settings(&mut self, from: importer::Source) -> bool {
        let name = from.name();
        let dir = config::config_dir();
        if self.confirmed {
            let Some(plan) = self.importing.take() else {
                return false;
            };
            let done = config::ensure_starter_files()
                .map_err(|e| e.to_string())
                .and_then(|_| plan.apply(from, &dir));
            if let Err(e) = &done {
                self.error_toast(&format!("Couldn't take over {name}'s settings"), e);
            }
            self.reload_config();
            self.redraw_all();
            if done.is_ok() {
                let what = "They are in config.toml and keybinds now.".to_string();
                self.push_toast(format!("Settings from {name}"), what, "done", None);
            }
            return done.is_ok();
        }
        let plan = match importer::look(from, &importer::Here::find(), &dir) {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                let what = "It has no settings file on this computer.".to_string();
                self.push_toast(format!("Nothing from {name}"), what, "idle", None);
                return true;
            }
            Err(e) => {
                self.error_toast(&format!("Couldn't read {name}'s settings"), &e);
                return false;
            }
        };
        if plan.is_empty() {
            let mut what = "Everything Ringmaster can use is the same already.".to_string();
            if !plan.skipped.is_empty() {
                what = plan.text().trim_start().to_string();
            }
            self.push_toast(format!("Nothing new in {name}"), what, "idle", None);
            return true;
        }
        let (Some(wid), Some(w)) = (self.active, win_ref!(self)) else {
            return false;
        };
        let proxy = self.proxy.clone();
        os::confirm_required(
            &w.window,
            &format!("Use {name}'s settings?"),
            &plan.text(),
            "Use Them",
            move || {
                let action = Action::ImportSettings(from);
                let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action));
            },
        );
        self.importing = Some(plan);
        true
    }

    /// Reads the keys once the section is shown (again after a reload).
    fn load_shortcuts(&mut self) {
        if self.shortcuts.is_some() {
            return;
        }
        let (files, problem) = match shortcuts::Files::read(&config::config_dir()) {
            Ok(files) => {
                let wrong = files.problems();
                let more = match wrong.len() {
                    0 | 1 => String::new(),
                    n => format!(" (and {} more)", n - 1),
                };
                let first = wrong.first().map(|e| format!("keybinds, {e}{more}"));
                (files, first)
            }
            Err(e) => (shortcuts::Files::default(), Some(e)),
        };
        self.shortcuts = Some(Shortcuts {
            rows: shortcuts::rows(&self.palette_entries, &files),
            problem,
        });
    }

    /// The section's state in this window and the commands, while it shows.
    fn shortcuts_page(&mut self) -> Option<(&mut Win, &Shortcuts)> {
        if !self.settings_shows(self.active?, shortcuts::SECTION) {
            return None;
        }
        self.load_shortcuts();
        Some((win!(self)?, self.shortcuts.as_ref()?))
    }

    /// Selects the row that `to` makes of the selected one and the last.
    fn select_shortcut(&mut self, to: impl Fn(usize, usize) -> usize) {
        let Some((w, k)) = self.shortcuts_page() else {
            return;
        };
        let shown = w.shortcuts.shown(&k.rows);
        let lines = shortcuts::lines(&k.rows, &shown);
        let last = shown.len().saturating_sub(1);
        let Some((_, row)) = w.settings.as_mut() else {
            return;
        };
        *row = to(*row, last).min(last);
        w.shortcuts.show(&lines, *row);
        w.window.request_redraw();
    }

    /// Selects this command, if it is shown.
    fn select_command(&mut self, action: &str) {
        let Some((w, k)) = self.shortcuts_page() else {
            return;
        };
        let shown = w.shortcuts.shown(&k.rows);
        let at = shown.iter().position(|i| k.rows[*i].action == action);
        self.select_shortcut(|now, _| at.unwrap_or(now));
    }

    /// Waits for a key for row `at`: in place of its key number `key`, or
    /// one more.
    fn record_shortcut(&mut self, at: usize, key: usize) {
        self.select_shortcut(|_, _| at);
        let Some((w, k)) = self.shortcuts_page() else {
            return;
        };
        let shown = w.shortcuts.shown(&k.rows);
        let Some(row) = shown.get(at).map(|i| &k.rows[*i]) else {
            return;
        };
        w.shortcuts.recording = Some(Recording {
            action: Some(row.action.clone()),
            old: row.keys.get(key).map(|b| b.keys.clone()),
            asks: None,
        });
        self.set_recording();
    }

    /// A key was pressed for the command that waits, or to look it up.
    fn shortcut_pressed(&mut self, keys: Vec<engine::keybind::Trigger>) {
        let Some((w, _)) = self.shortcuts_page() else {
            return;
        };
        let looking = matches!(&w.shortcuts.recording, Some(r) if r.action.is_none());
        if looking {
            w.shortcuts.recording = None;
            w.shortcuts.key = Some(keys);
            self.select_shortcut(|_, _| 0);
        } else {
            self.plan_shortcut(Change::Key(keys));
        }
    }

    /// Changes the command that waits, or asks first when that takes a key
    /// from something else.
    fn plan_shortcut(&mut self, change: Change) {
        let binds = self.user.keybinds.clone();
        let Some((w, k)) = self.shortcuts_page() else {
            return;
        };
        let Some(rec) = w.shortcuts.recording.as_mut() else {
            return;
        };
        let Some(action) = rec.action.as_deref() else {
            return;
        };
        let clash = |keys: &[engine::keybind::Trigger]| {
            shortcuts::clash(&k.rows, &binds, action, keys)
        };
        let found = match &change {
            Change::Key(keys) => clash(keys),
            // Its own keys of programs (⌥←) are no news.
            Change::Default => engine::action::Action::parse(action)
                .map(|a| shortcuts::built_in(&a))
                .unwrap_or_default()
                .iter()
                .filter_map(|keys| clash(keys))
                .find(|c| !matches!(c, shortcuts::Clash::Programs { .. })),
            Change::NoKey => None,
        };
        match found {
            Some(clash) => rec.asks = Some((change, clash)),
            None => self.change_shortcut(change),
        }
    }

    /// Writes a change of the command that waits, and uses it.
    fn change_shortcut(&mut self, change: Change) {
        let Some((w, _)) = self.shortcuts_page() else {
            return;
        };
        let Some(Recording {
            action: Some(action),
            old,
            ..
        }) = w.shortcuts.recording.take()
        else {
            return;
        };
        self.set_recording();
        let dir = config::config_dir();
        let written = config::ensure_starter_files()
            .map_err(|e| e.to_string())
            .and_then(|_| shortcuts::Files::read(&dir))
            .and_then(|before| {
                let mut after = before.clone();
                match &change {
                    Change::Key(keys) => after.change(&action, old.as_deref(), Some(keys)),
                    Change::NoKey => after.change(&action, old.as_deref(), None),
                    Change::Default => after.reset(&action),
                }
                after.write(&dir, &before)
            });
        match written {
            Ok(()) => {
                self.reload_config();
                self.select_command(&action);
            }
            Err(e) => self.error_toast("Couldn't save the shortcut", &e),
        }
    }

    /// Takes a key that something else has.
    fn take_shortcut(&mut self) {
        let Some((w, _)) = self.shortcuts_page() else {
            return;
        };
        let asked = w.shortcuts.recording.as_mut().and_then(|r| r.asks.take());
        match asked {
            Some((change, clash)) if clash.can_take() => self.change_shortcut(change),
            _ => {}
        }
    }

    fn shortcuts_hit(&mut self, hit: KeysHit) {
        let Some((w, _)) = self.shortcuts_page() else {
            return;
        };
        let page = &mut w.shortcuts;
        match hit {
            KeysHit::Take => self.take_shortcut(),
            KeysHit::Remove => self.plan_shortcut(Change::NoKey),
            KeysHit::Restore => self.plan_shortcut(Change::Default),
            KeysHit::Change(row, key) => self.record_shortcut(row, key),
            KeysHit::Row(row) => {
                page.recording = None;
                self.select_shortcut(|_, _| row);
            }
            KeysHit::Cancel => page.recording = None,
            KeysHit::Show(filter) => {
                page.recording = None;
                page.filter = filter;
                self.select_shortcut(|_, _| 0);
            }
            KeysHit::LookUp => {
                page.recording = Some(Recording {
                    action: None,
                    old: None,
                    asks: None,
                });
            }
            KeysHit::Clear => {
                let filter = page.filter;
                *page = shortcuts::Page {
                    filter,
                    room: page.room,
                    ..Default::default()
                };
                self.select_shortcut(|_, _| 0);
            }
            KeysHit::OpenFile => {
                let opened = config::ensure_starter_files()
                    .map(|_| config::config_dir().join("keybinds"))
                    .and_then(|path| open_text_command().arg(path).spawn());
                if let Err(e) = opened {
                    self.error_toast("Couldn't open the keybinds file", &e.to_string());
                }
            }
        }
        self.set_recording();
    }

    /// Keys while Settings shows the section. False: the settings screen's
    /// own (Tab, Esc) and Ringmaster's shortcuts.
    fn shortcuts_key(&mut self, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let edit = self.edit_key(event);
        let mods = input::mods_bits(self.modifiers);
        let (cmd, shift) = (self.modifiers.super_key(), self.modifiers.shift_key());
        let ch = input::physical_char(event.physical_key);
        let Some((w, _)) = self.shortcuts_page() else {
            return false;
        };
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        let page = &mut w.shortcuts;
        if let Some(rec) = &page.recording {
            let (command, asks) = (rec.action.is_some(), rec.asks.is_some());
            match named.filter(|_| mods == 0) {
                Some(NamedKey::Escape) => self.shortcuts_hit(KeysHit::Cancel),
                Some(NamedKey::Enter) if asks => self.take_shortcut(),
                Some(NamedKey::Backspace | NamedKey::Delete) if command => {
                    self.plan_shortcut(Change::NoKey);
                }
                Some(NamedKey::Tab) if command => self.plan_shortcut(Change::Default),
                _ => {
                    if let Some(keys) = shortcuts::record(&event.logical_key, ch, mods) {
                        self.shortcut_pressed(keys);
                    }
                }
            }
            self.redraw_all();
            return true;
        }
        if let Some(edit) = edit {
            if page.key.is_some() {
                self.shortcuts_hit(KeysHit::Clear);
            } else if page.query.edit(edit) {
                self.shortcuts_found();
            }
            return true;
        }
        let typed = match (cmd, ch) {
            (true, Some('v')) => pbpaste(),
            (true, _) => return false,
            _ => event.text.as_deref().map(String::from),
        };
        let fits = page.room.max(1);
        match named {
            Some(NamedKey::Escape) if page.key.is_some() || !page.query.query.is_empty() => {
                self.shortcuts_hit(KeysHit::Clear);
            }
            Some(NamedKey::Escape | NamedKey::Tab) => return false,
            Some(NamedKey::ArrowDown) => self.select_shortcut(|row, _| row + 1),
            Some(NamedKey::ArrowUp) => self.select_shortcut(|row, _| row.saturating_sub(1)),
            Some(NamedKey::PageDown) => self.select_shortcut(|row, _| row + fits),
            Some(NamedKey::PageUp) => self.select_shortcut(|row, _| row.saturating_sub(fits)),
            Some(NamedKey::Enter) => {
                let row = w.settings.map_or(0, |(_, row)| row);
                self.record_shortcut(row, if shift { usize::MAX } else { 0 });
            }
            _ => {
                let text = typed.unwrap_or_default().replace(['\n', '\r'], " ");
                if text.is_empty() || text.contains(char::is_control) {
                    return !cmd;
                }
                page.key = None;
                page.query.insert(&text);
                self.shortcuts_found();
            }
        }
        self.redraw_all();
        true
    }

    /// The search changed: from its first row.
    fn shortcuts_found(&mut self) {
        if let Some((w, _)) = self.shortcuts_page() {
            w.shortcuts.scroll = 0;
        }
        self.select_shortcut(|_, _| 0);
    }

    /// The wheel over Settings moves the list.
    fn shortcuts_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let Some((w, k)) = self.shortcuts_page() else {
            return false;
        };
        let line = w.renderer.ui_h as f64 * 5.0 / 3.0;
        let lines = shortcuts::lines(&k.rows, &w.shortcuts.shown(&k.rows)).len();
        let moved = match delta {
            MouseScrollDelta::LineDelta(_, y) => y as f64 * 3.0 * line,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        self.scroll_pixels += moved;
        let whole = (self.scroll_pixels / line).trunc();
        self.scroll_pixels -= whole * line;
        if let Some(w) = win!(self) {
            w.shortcuts.wheel(lines, -(whole as isize));
            w.window.request_redraw();
        }
        true
    }

    /// Opens Settings at Shortcuts with the command of these keys.
    fn show_shortcut(&mut self, event_loop: &ActiveEventLoop, keys: &str) {
        let open = Action::Settings(shortcuts::SECTION.to_lowercase());
        self.perform(event_loop, &open);
        let bare = keys.trim_start_matches("global:");
        if let Some((w, _)) = self.shortcuts_page() {
            w.shortcuts.key = engine::keybind::parse_keys(bare).ok();
        }
        self.redraw_all();
    }
}
