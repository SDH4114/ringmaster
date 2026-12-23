// Pinned spaces, settings that are typed, and cleaning up worktrees by rules, in the window. Part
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

impl Win {
    /// Closes the palette; Settings are back when they asked there.
    fn close_palette(&mut self) {
        let ask = self.palette.take().and_then(|p| p.ask);
        if ask.is_some_and(|a| matches!(a.then, palette::Answer::Setting(_))) {
            self.settings = self.settings_back.take();
        }
    }
}

impl App {
    /// Asks for the text of a setting, in the palette's field.
    fn ask_setting(&mut self, key: &'static str, title: &str, now: String) {
        let Some(w) = win!(self) else { return };
        w.settings_back = w.settings.take();
        let label = format!("{title} (empty = none)");
        let then = palette::Answer::Setting(key);
        w.palette = Some(palette::Palette::asking(label, now, then));
        w.window.request_redraw();
    }

    /// Writes it; what can't be right is asked again, with the reason.
    fn type_setting(&mut self, key: &'static str, text: String) {
        let saved = match settings::typed(key, &text) {
            Ok(value) => settings::save(key, &value),
            Err(e) => {
                let Some(w) = win!(self) else { return };
                let then = palette::Answer::Setting(key);
                w.palette = Some(palette::Palette::asking(e, text, then));
                return w.window.request_redraw();
            }
        };
        if let Err(e) = saved {
            self.error_toast("Couldn't save the setting", &e);
        }
        if let Some(w) = win!(self) {
            w.settings = w.settings_back.take();
        }
        self.reload_config();
        self.redraw_all();
    }
}
