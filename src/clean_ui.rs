// Pinned spaces, settings that are typed, and the automatic cleanup of
// worktrees, in the window. Part of main.rs.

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

impl App {
    // ---- worktrees that are cleaned up by rules ----

    /// Starts a look when it is time for one.
    fn clean_tick(&mut self, now: Instant) {
        const FIRST: Duration = Duration::from_secs(10 * 60);
        let Some(rules) = trees::clean::Rules::of(&self.user.config) else {
            self.clean_next = None;
            return;
        };
        if self.cleaning {
            return;
        }
        let at = *self.clean_next.get_or_insert(now + FIRST);
        if now < at {
            return;
        }
        // A question nobody is there to see would count for the day. And
        // without the core nobody knows about the helpers' worktrees.
        let seen = rules.auto || self.wins.values().any(|w| w.has_focus);
        let core = self.core.clone();
        if !seen || self.user.config.core && core.is_none() {
            self.clean_next = Some(now + FIRST);
            return;
        }
        (self.cleaning, self.clean_next) = (true, None);
        let shown: Vec<PathBuf> = self
            .open_windows()
            .filter(|(_, w)| !w.empty)
            .filter_map(|(_, w)| w.space_cwd(w.book.current_space()))
            .map(|d| d.canonicalize().unwrap_or(d))
            .collect();
        let (shell, proxy) = (self.login_shell(), self.proxy.clone());
        std::thread::spawn(move || {
            let state = session::state_dir();
            let around = || {
                // Turned off meanwhile: nothing more goes.
                if trees::clean::Rules::of(&config::UserLayer::load().config).is_none() {
                    return Err("it is off".to_string());
                }
                let terminals = match &core {
                    None => Vec::new(),
                    Some(c) => {
                        let all = c.call(daemon::proto::Op::Ls { all: true });
                        serde_json::from_value(all.map_err(|e| e.message)?)
                            .map_err(|e| e.to_string())?
                    }
                };
                trees::clean::Around::read(&state, &terminals, &shown)
            };
            let done = trees::clean::Round {
                rules,
                state: state.clone(),
                now: unix_now(),
                around: &around,
                pulls: &trees::pulls_of,
                // From the Dock the app has only the system's short PATH.
                path: &|| agenttask::login_path(&shell),
            }
            .run();
            let _ = proxy.send_event(UserEvent::Cleaned(done));
        });
    }

    fn cleaned(
        &mut self,
        event_loop: &ActiveEventLoop,
        done: Result<trees::clean::Outcome, String>,
    ) {
        self.cleaning = false;
        let done = match done {
            Ok(d) => d,
            Err(e) => {
                self.clean_next = Some(Instant::now() + Duration::from_secs(6 * 3600));
                return self.error_toast("Worktrees aren't cleaned up", &e);
            }
        };
        self.clean_next = Some(Instant::now() + Duration::from_secs(done.next.max(60)));
        let front = self.active;
        for e in done.removed.iter().filter(|e| !e.path.exists()) {
            self.close_folder(event_loop, &e.path);
        }
        self.active = front.filter(|w| self.wins.contains_key(w)).or(self.active);
        if let Some((title, body)) = done.question() {
            self.clean_toast(title, body, "done", "picked");
        }
        if let Some((title, body)) = done.news() {
            let state = if done.removed.is_empty() { "error" } else { "done" };
            self.clean_toast(title, body, state, "removed");
        }
    }

    fn clean_toast(&mut self, title: String, body: String, state: &str, what: &str) {
        if !self.wins.values().any(|w| w.has_focus) {
            return notify(&title, &body);
        }
        self.push_toast(title, body, state, None);
        if let Some(t) = self.toasts.first_mut() {
            t.action = Some(Action::CleanWorktreesAt(what.into()));
            t.button = Some("Show");
            t.until = Instant::now() + Duration::from_secs(60);
        }
    }

    /// `ring worktrees` with what the automatic cleanup asked about or did.
    fn show_cleaned(&mut self, what: &str) {
        let argv = ["ring", "worktrees", &format!("--{what}")].map(String::from);
        let here = self.git_root(None).ok().or_else(|| self.space_folder());
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv.to_vec(), "Worktrees".into(), here);
    }
}
