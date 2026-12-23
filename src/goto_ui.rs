// Go To in the window: what the list is made of and what comes in while
// it is open. Included by main.rs.

/// Saved sessions are shown again for this long without asking the agents
/// that have to be started to tell.
const SESSIONS_KEPT: Duration = Duration::from_secs(5 * 60);

/// What a list of saved sessions was made for.
#[derive(PartialEq)]
struct SessionsOf {
    dirs: Vec<PathBuf>,
    /// The sessions that were open: one that ends is in the list then.
    open: Vec<String>,
}

impl App {
    /// Go To: open terminals, the project's files, saved sessions and what
    /// can be started here.
    fn go_to(&mut self) {
        let mut open = self.places(None);
        open.extend(self.empty_spaces());
        let local = self.spawn_machine().is_none();
        let root = self.space_folder().filter(|d| local && d.is_dir());
        let pool = goto::Pool::new(open, self.new_things(local), root.clone());
        let Some(w) = win!(self) else { return };
        let wid = w.window.id();
        w.popup = None;
        w.palette = Some(palette::Palette::anything(pool));
        w.window.request_redraw();
        let Some(root) = root else { return };
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let files = editor::edit::project_files(&root);
            let _ = proxy.send_event(UserEvent::ProjectFiles(wid, root, files));
        });
    }

    fn on_project_files(&mut self, wid: WindowId, root: PathBuf, files: Vec<String>) {
        let Some(w) = self.wins.get_mut(&wid) else { return };
        if let Some(p) = &mut w.palette {
            p.add(|pool| {
                if pool.root.as_ref() == Some(&root) {
                    pool.set_files(files);
                }
            });
            w.window.request_redraw();
        }
    }

    /// Spaces without a terminal: no pane leads there.
    fn empty_spaces(&self) -> Vec<palette::Place> {
        let mut out = Vec::new();
        for (wid, w) in self.open_windows().filter(|(id, _)| Some(**id) != self.quick) {
            for s in &w.book.spaces {
                let Some(tab) = w.book.space_tab(s.id) else {
                    continue;
                };
                if w.empty || !w.book.tabs_of(s.id).iter().all(|t| w.is_ghost(*t)) {
                    continue;
                }
                out.push(palette::Place {
                    tab: Some(tab),
                    title: w.space_label(s.id),
                    detail: "space without terminals".into(),
                    to: sidebar::Click::Window(*wid),
                    icon: None,
                });
            }
        }
        out
    }

    fn new_things(&self, local: bool) -> Vec<palette::Place> {
        let place = |title: &str, detail: &str, action, icon| palette::Place {
            tab: None,
            title: title.into(),
            detail: detail.into(),
            to: sidebar::Click::Act(action),
            icon,
        };
        let mut out = vec![place("New Terminal", "", Action::NewTab, None)];
        for l in self.agents_here() {
            let detail = match self.opens_as_chat(&l.id) {
                true => "new chat",
                false => "new terminal",
            };
            let icon = icons::find(&l.agent);
            out.push(place(&l.name, detail, Action::StartAgent(l.id), icon));
        }
        if local {
            let from = Action::WorkspaceFrom(String::new());
            out.push(place("Continue a Session…", "", Action::ChatHistory, None));
            out.push(place("New Worktree From Issue, Pull/Merge Request or Branch…", "", from, None));
        }
        out
    }

    /// The agents that can be started; the usual ones while nobody knows
    /// yet which are installed.
    fn agents_here(&self) -> Vec<profiles::Listed> {
        let found = self.agents_found.lock().ok().and_then(|f| f.clone());
        let mut all = profiles::listed(&profiles::load().0, found.as_deref());
        all.retain(|l| l.there);
        all
    }

    /// Something was typed into the open list.
    fn palette_typed(&mut self) {
        self.fill_sources();
        // Whoever types looks for something that may not be open.
        let Some(w) = win!(self) else { return };
        let Some(p) = &mut w.palette else { return };
        let typed = !p.query.trim().is_empty();
        let Some(pool) = p.pool.as_mut().filter(|p| typed && !p.asked) else {
            return;
        };
        pool.asked = true;
        let wid = w.window.id();
        self.ask_sessions(wid, false);
        self.on_chat_sessions(wid, Vec::new());
    }

    /// The wheel goes through the open list, not through what is behind it.
    fn palette_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let rows = self.palette_len();
        let Some(w) = win!(self) else { return false };
        let Some(p) = &mut w.palette else { return false };
        let row = w.renderer.ui_h as f64 * 5.0 / 3.0;
        self.scroll_pixels += match delta {
            MouseScrollDelta::LineDelta(_, y) => y as f64 * row,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        let by = (self.scroll_pixels / row).trunc();
        self.scroll_pixels -= by * row;
        p.selected = p.selected.saturating_add_signed(-by as isize).min(rows.saturating_sub(1));
        w.window.request_redraw();
        true
    }

    /// Asks the agents for their saved sessions in this folder, each in the
    /// background (`UserEvent::ChatSessions`), unless they told just now.
    fn ask_sessions(&mut self, wid: WindowId, again: bool) {
        let mut dirs = vec![self.inherited_cwd(true)];
        dirs.extend(self.space_folder().filter(|d| *d != dirs[0]));
        let of = SessionsOf {
            open: self.open_sessions().map(|(_, s)| s.to_string()).collect(),
            dirs: dirs.clone(),
        };
        let kept = |(o, at): &(SessionsOf, Instant)| *o == of && at.elapsed() < SESSIONS_KEPT;
        let kept = !again && self.sessions_of.as_ref().is_some_and(kept);
        if !kept {
            self.sessions_of = Some((of, Instant::now()));
            self.chat_sessions.clear();
        }
        let found = self.agents_found.lock().ok().and_then(|f| f.clone());
        let found = found.unwrap_or_else(|| vec!["claude".into()]);
        let (all, _) = profiles::load();
        for l in profiles::listed(&all, Some(&found)) {
            let own = all.iter().find(|p| p.id == l.id);
            // A profile without a home of its own has its agent's sessions.
            let same = l.id != l.agent && own.is_none_or(|p| p.env.is_empty());
            // Claude's are files here, quickly read again.
            if !l.there || same || !chat::supports(&l.agent) || kept && l.agent != "claude" {
                continue;
            }
            let of = own.cloned().unwrap_or_else(|| profiles::Profile::plain(&l.id));
            let (proxy, dirs) = (self.proxy.clone(), dirs.clone());
            std::thread::spawn(move || {
                for d in dirs {
                    let list = chat::history::list(&of, &d.to_string_lossy());
                    if !list.is_empty() {
                        let _ = proxy.send_event(UserEvent::ChatSessions(wid, list));
                    }
                }
            });
        }
    }

    /// Sessions an agent told of: into the list that is open.
    fn on_chat_sessions(&mut self, wid: WindowId, list: Vec<chat::history::Saved>) {
        // Another folder's, asked for before.
        for s in list {
            let of = self.sessions_of.as_ref().map(|s| &s.0.dirs);
            let here = |dirs: &Vec<PathBuf>| dirs.iter().any(|d| d.as_os_str() == s.cwd.as_str());
            if of.is_some_and(here) {
                self.chat_sessions.retain(|o| o.id != s.id);
                self.chat_sessions.push(s);
            }
        }
        self.chat_sessions.sort_by_key(|s| std::cmp::Reverse(s.at));
        let now = (chat::host::now_ms() / 1000) as i64;
        let (all, _) = profiles::load();
        let places: Vec<palette::Place> = self
            .chat_sessions
            .iter()
            .map(|s| palette::Place {
                tab: None,
                title: s.title.clone(),
                detail: {
                    let when = match self.pane_of_session(&s.id) {
                        Some(_) => "open".into(),
                        None => chat::history::ago(now - s.at),
                    };
                    match s.agent == profiles::agent_of(&all, &s.agent) {
                        true => when,
                        false => format!("{} · {when}", profiles::name_of(&all, &s.agent)),
                    }
                },
                to: sidebar::Click::Chat(
                    format!("{} --resume {}", s.agent, s.id),
                    s.cwd.clone(),
                ),
                icon: icons::find(&profiles::agent_of(&all, &s.agent)),
            })
            .collect();
        let Some(w) = self.wins.get_mut(&wid) else { return };
        let Some(p) = &mut w.palette else { return };
        match p.list {
            palette::List::Sessions => p.places = Some(places),
            palette::List::Anything => p.add(|pool| pool.sessions = places),
            _ => return,
        }
        w.window.request_redraw();
    }

    /// The pane where a session goes on, as a chat or in its agent's own
    /// interface.
    fn pane_of_session(&self, id: &str) -> Option<PaneId> {
        let mut open = self.open_sessions();
        open.find(|(_, s)| *s == id).map(|(pane, _)| pane)
    }

    fn open_sessions(&self) -> impl Iterator<Item = (PaneId, &str)> {
        let panes = self.open_windows().flat_map(|(_, w)| &w.panes);
        panes.filter_map(|(id, p)| {
            let chat = p.term.chat.as_ref().map(|c| c.session.as_str());
            let said = p.status.as_ref().map(|s| s.session.as_str());
            let session = chat.filter(|s| !s.is_empty()).or(said)?;
            (!session.is_empty()).then_some((*id, session))
        })
    }
}
