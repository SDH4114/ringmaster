/// How many spaces are archived, read from disk at most every 2 s (the
/// sidebar asks each frame); `fresh` forgets the cached number.
fn archived_count(fresh: bool) -> usize {
    static SEEN: std::sync::Mutex<Option<(Instant, usize)>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if fresh {
        *seen = None;
        return 0;
    }
    match *seen {
        Some((at, n)) if at.elapsed() < Duration::from_secs(2) => n,
        _ => {
            let n = archive::count_in(&archive::dir());
            *seen = Some((Instant::now(), n));
            n
        }
    }
}

impl App {
    fn ask_archive_space(&mut self) {
        let Some(wid) = self.active else { return };
        let Some(w) = self.wins.get(&wid).filter(|w| !w.empty) else {
            return;
        };
        let sid = w.book.current_space();
        let name = w.space_label(sid);
        let empty = w.book.tabs_of(sid).iter().all(|t| w.is_ghost(*t));
        let preset = match self.capture_space_preset(&name) {
            Ok(preset) => Box::new(preset),
            Err(e) => {
                self.error_toast("Couldn't archive space", &e);
                return;
            }
        };
        let proxy = self.proxy.clone();
        os::confirm_required(
            &w.window,
            &format!("Archive {name}?"),
            "Its terminals and programs will stop. The checkout and files stay on disk. Tabs, layout and saved launch commands can be restored from Archived Spaces.",
            "Archive",
            move || {
                let _ = proxy.send_event(UserEvent::ArchiveSpace(wid, sid, preset.clone(), empty));
            },
        );
    }

    fn archive_confirmed(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        sid: workspace::SpaceId,
        preset: &presets::Preset,
        empty: bool,
    ) {
        let Some(space) = self.wins.get(&wid).and_then(|w| w.book.space(sid)) else {
            return;
        };
        let source_preset = space.preset.clone();
        let record = match archive::save_in(&archive::dir(), preset, empty) {
            Ok(record) => record,
            Err(e) => {
                self.error_toast("Couldn't archive space", &e);
                return;
            }
        };
        if let Some(name) = source_preset
            && presets::find(&name).is_some_and(|p| p.open_on_launch)
            && let Err(e) = presets::set_open_on_launch(&name, false)
        {
            let _ = archive::remove_in(&archive::dir(), &record.id);
            self.error_toast("Couldn't disable preset auto-open", &e);
            return;
        }
        archived_count(true);
        self.close_space(event_loop, wid, sid, false);
        self.sync_projects(true);
        self.push_toast(
            "Space archived".into(),
            "Restore it from Archived at the top of Spaces".into(),
            "done",
            None,
        );
    }

    /// The archived spaces as a menu: under `under` (the sidebar's
    /// Archived button), else under the tab row's "+".
    fn show_archived_spaces(&mut self, under: Option<Rect>) {
        let (records, broken) = match archive::list_in(&archive::dir()) {
            Ok(found) => found,
            Err(e) => {
                self.error_toast("Couldn't read archived spaces", &e);
                return;
            }
        };
        if let Some(first) = broken.first() {
            self.error_toast(
                &format!("{} archive file(s) couldn't be read", broken.len()),
                first,
            );
        }
        let mut entries = vec![popup::Entry::heading("Archived spaces")];
        if records.is_empty() {
            entries.push(popup::Entry::hint("No archived spaces"));
        }
        for record in records {
            let mut entry =
                popup::Entry::item(record.preset.name, Action::RestoreArchive(record.id));
            entry.detail = match &record.preset.machine {
                Some(host) => format!("{host}: {}", record.preset.dir),
                None => record.preset.dir,
            };
            entry.symbol = Some("archivebox");
            entries.push(entry);
        }
        self.place_popup(entries, false, under);
    }

    fn restore_archived_space(&mut self, id: &str) {
        let record = match archive::list_in(&archive::dir()) {
            Ok((records, _)) => match records.into_iter().find(|r| r.id == id) {
                Some(record) => record,
                None => {
                    self.error_toast("Archived space", "This archive no longer exists.");
                    return;
                }
            },
            Err(e) => {
                self.error_toast("Couldn't restore space", &e);
                return;
            }
        };
        let folder = record.preset.folder();
        if self
            .all_projects()
            .iter()
            .any(|p| p.machine == record.preset.machine && worktree::expand(&p.dir) == folder)
        {
            self.error_toast(
                "Space is already open",
                "Close its current space before restoring this archive.",
            );
            return;
        }
        if record.preset.machine.is_none() && !folder.is_dir() {
            self.error_toast("Project folder is missing", &folder.display().to_string());
            return;
        }
        let opened = if record.empty {
            let ghost_id = self.next_id;
            self.next_id += 1;
            let Some(w) = win!(self) else { return };
            let old = w.empty.then_some(w.book.current);
            let (sid, tid) = w
                .book
                .insert_space(Some(record.preset.name.clone()), TabState::new(ghost_id));
            let s = w.book.space_mut(sid).unwrap();
            s.dir = Some(folder);
            s.machine = record.preset.machine.clone();
            s.env = record.preset.env.clone();
            w.show_tab(tid);
            if let Some(old) = old {
                w.book.remove_parked(old);
                w.empty = false;
            }
            true
        } else {
            self.open_space_from(&record.preset, None)
        };
        if opened {
            self.sync_projects(true);
            if let Err(e) = archive::remove_in(&archive::dir(), &record.id) {
                self.error_toast("Space restored; archive kept", &e);
            }
            archived_count(true);
            self.redraw_all();
        }
    }
}

impl App {
    fn show_feed(&mut self, view: activity::View) {
        use activity::View;
        let places = match view {
            View::Attention | View::Working => self.places(Some(view)),
            View::History | View::Unread => {
                let mut places = Vec::new();
                for event in &self.activity.rows {
                    if view == View::Unread && !event.unread {
                        continue;
                    }
                    let Some((wid, w)) = self
                        .open_windows()
                        .find(|(_, w)| w.panes.contains_key(&event.pane))
                    else {
                        continue;
                    };
                    let Some(pane) = w.panes.get(&event.pane) else {
                        continue;
                    };
                    let name = if event.app.is_empty() {
                        pane.title()
                    } else {
                        event.app.clone()
                    };
                    let time = tabstatus::strftime("%H:%M", event.time);
                    let state = sidebar::state_words(event.state);
                    let mark = if event.unread { "● " } else { "" };
                    places.push(palette::Place {
                        tab: None,
                        title: format!("{mark}{time}  {name} · {state}  {}", event.message),
                        detail: event.project.clone(),
                        to: sidebar::Click::Pane(*wid, event.pane),
                        icon: pane_icon(pane, &self.core_infos),
                    });
                }
                places
            }
        };
        if places.is_empty() {
            self.push_toast(
                view.label().into(),
                "No matching activity".into(),
                "idle",
                None,
            );
        } else if let Some(w) = win!(self) {
            w.popup = None;
            let mut picker = palette::Palette::goto(places);
            picker.caption = Some(view.label());
            w.palette = Some(picker);
            w.window.request_redraw();
        }
    }

    fn checkpoint_folder(&self, sid: workspace::SpaceId) -> Result<PathBuf, String> {
        let w = win_ref!(self).ok_or("No window")?;
        if sid != w.book.current_space() {
            return Err("Workspace changed. Try again.".into());
        }
        if w.book.space(sid).is_none_or(|s| s.machine.is_some()) {
            return Err("Select a local workspace".into());
        }
        w.space_cwd(sid)
            .ok_or_else(|| "Choose a folder first".into())
    }

    fn workspace_checkpoint(&mut self, status: bool) {
        let Some(w) = win_ref!(self) else { return };
        let sid = w.book.current_space();
        let record = match self
            .checkpoint_folder(sid)
            .and_then(|root| checkpoint::get(&root))
        {
            Ok(r) => r,
            Err(e) => {
                self.error_toast("Workspace", &e);
                return;
            }
        };
        if status {
            let mut entries = vec![popup::Entry::heading("Workspace status")];
            for value in checkpoint::STATUSES.iter().copied().chain([""]) {
                let mut entry = popup::Entry::item(
                    if value.is_empty() {
                        "No status".into()
                    } else {
                        value.replace('-', " ")
                    },
                    Action::SetWorkspaceStatus(sid, value.into()),
                );
                if value == record.status {
                    entry.symbol = Some("checkmark");
                    entry.detail = "Current".into();
                }
                entries.push(entry);
            }
            self.place_popup(entries, false, None);
        } else if let Some(w) = win!(self) {
            w.palette = Some(palette::Palette::asking(
                "Workspace note · empty clears".into(),
                record.note,
                palette::Answer::WorkspaceNote(sid),
            ));
            w.window.request_redraw();
        }
    }

    fn write_checkpoint(
        &mut self,
        sid: workspace::SpaceId,
        status: Option<&str>,
        note: Option<&str>,
    ) {
        match self
            .checkpoint_folder(sid)
            .and_then(|root| checkpoint::update(&root, status, note))
        {
            Ok(record) => self.push_toast(
                "Workspace updated".into(),
                if record.status.is_empty() {
                    "Saved locally".into()
                } else {
                    record.status
                },
                "done",
                None,
            ),
            Err(e) => self.error_toast("Workspace", &e),
        }
    }
}

impl App {
    fn find_repositories(&mut self) {
        let Some(w) = win_ref!(self) else { return };
        let wid = w.window.id();
        let sid = w.book.current_space();
        let root = match self.checkpoint_folder(sid) {
            Ok(root) => root,
            Err(e) => {
                self.error_toast("Repositories", &e);
                return;
            }
        };
        let tx = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = tx.send_event(UserEvent::Repositories(wid, sid, projects::nested(&root)));
        });
    }

    fn open_member(&mut self, sid: workspace::SpaceId, path: PathBuf) {
        if let Err(e) = self.checkpoint_folder(sid) {
            self.error_toast("Workspace", &e);
            return;
        }
        if !path.is_dir() {
            self.error_toast("Workspace", "Folder is no longer available");
            return;
        }
        let Some(w) = win!(self) else { return };
        let canonical = path.canonicalize().unwrap_or(path);
        let existing = w
            .book
            .spaces
            .iter()
            .find(|s| {
                s.machine.is_none()
                    && s.dir.as_ref().is_some_and(|p| {
                        p == &canonical || p.canonicalize().is_ok_and(|p| p == canonical)
                    })
            })
            .map(|s| s.id);
        if let Some(existing) = existing
            && let Some(tab) = w.book.space_tab(existing)
        {
            w.show_tab(tab);
            self.redraw_all();
            return;
        }
        let parent = w.book.space(sid).and_then(|s| s.parent).unwrap_or(sid);
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.open_space_at(canonical, name, Some(parent));
    }
}

/// Moving tabs and panes between spaces (any window) from menus, the
/// palette and keys: the same moves dragging does.
impl App {
    /// `pane` if it is a pane of the shown tab, else the shown tab's
    /// focused pane; None when the window has nothing to move.
    fn movable_pane(&self, pane: Option<u64>) -> Option<PaneId> {
        if self.active == self.quick {
            return None;
        }
        let w = win_ref!(self)?;
        if w.empty || w.shown_ghost() {
            return None;
        }
        match pane {
            Some(p) => w.layout.panes().contains(&p).then_some(p),
            None => Some(w.focused),
        }
    }

    /// A menu of the spaces the tab (or pane) can go to: this window's
    /// first, then other windows' under their titles, then New Space.
    fn move_to_space_picker(&mut self, pane: Option<u64>) {
        if self.movable_pane(pane).is_none() {
            return;
        }
        let Some(here) = self.active else { return };
        let mut wins: Vec<&Win> = self
            .wins
            .values()
            .filter(|w| {
                Some(w.window.id()) != self.quick
                    && !w.retired
                    && w.closed_until.is_none()
                    && !w.empty
            })
            .collect();
        wins.sort_by_key(|w| (w.window.id() != here, w.ns_id));
        let several = wins.len() > 1;
        let title = if pane.is_some() { "Move pane to" } else { "Move tab to" };
        let mut entries = vec![popup::Entry::heading(title)];
        for w in wins {
            let current = w.book.current_space();
            if several {
                let name = if w.window.id() == here {
                    "This window".to_string()
                } else {
                    w.window.title()
                };
                entries.push(popup::Entry::heading(name));
            }
            for sid in w.book.spaces.iter().map(|s| s.id) {
                // Its own space isn't offered: Move to New Tab does that
                // for a split pane.
                if w.window.id() == here && sid == current {
                    continue;
                }
                let Some(space) = w.book.space(sid) else { continue };
                let mut e = popup::Entry::item(w.space_label(sid), Action::MoveTo(pane, w.ns_id, sid));
                if let Some(dir) = &space.dir {
                    e.detail = sidebar::short_place(&dir.to_string_lossy());
                }
                if let Some(m) = &space.machine {
                    e.detail = m.clone();
                }
                entries.push(e);
            }
        }
        entries.push(popup::Entry::separator());
        entries.push(popup::Entry::item("New Space", Action::MoveToNewSpace(pane)));
        self.place_popup(entries, pane.is_some(), None);
    }

    /// Runs the picker's choice: the tab (its only pane chosen, or no
    /// pane) or the split pane goes to space `sid` of window `ns`.
    fn move_to(&mut self, pane: Option<u64>, ns: usize, sid: workspace::SpaceId) {
        let Some(id) = self.movable_pane(pane) else { return };
        let Some(wid) = self
            .wins
            .iter()
            .find(|(_, w)| w.ns_id == ns && w.book.space(sid).is_some())
            .map(|(id, _)| *id)
        else {
            return self.error_toast("Move", "That space is gone");
        };
        let Some(w) = win_ref!(self) else { return };
        if pane.is_some() && w.layout.len() > 1 {
            self.pane_to_tab(id, Some((wid, sid)));
        } else {
            let t = w.book.current;
            self.tab_to_space(t, wid, sid);
        }
    }

    /// A new space (named after the pane's folder, on its machine) takes
    /// the tab, or the pane when it is one of several.
    fn move_to_new_space(&mut self, pane: Option<u64>) {
        let Some(id) = self.movable_pane(pane) else { return };
        let Some(here) = self.active else { return };
        let ghost = self.next_id;
        self.next_id += 1;
        let Some(w) = win!(self) else { return };
        let from = w.book.current_space();
        let dir = w.panes.get(&id).and_then(Self::pane_cwd);
        let machine = w.book.space(from).and_then(|s| s.machine.clone());
        let env = w.book.space(from).map(|s| s.env.clone()).unwrap_or_default();
        // A placeholder tab holds the space until the move drops it.
        let (sid, _) = w.book.insert_space(None, TabState::new(ghost));
        if let Some(space) = w.book.space_mut(sid) {
            space.dir = dir;
            space.machine = machine;
            space.env = env;
        }
        if pane.is_some() && w.layout.len() > 1 {
            self.pane_to_tab(id, Some((here, sid)));
        } else {
            let t = w.book.current;
            self.tab_to_space(t, here, sid);
        }
    }
}

/// A whole space (its tabs running, its folder, name and settings) to
/// another window or a new one.
impl App {
    fn move_space_to_window(&mut self, event_loop: &ActiveEventLoop, ns: Option<usize>) {
        const TITLE: &str = "Move Space";
        if self.active == self.quick {
            return;
        }
        let Some(here) = self.active else { return };
        let Some(w) = win_ref!(self) else { return };
        if w.empty {
            return;
        }
        if w.book.spaces.len() < 2 {
            return self.error_toast(TITLE, "It's this window's only space");
        }
        let sid = w.book.current_space();
        let tabs: Vec<workspace::TabId> = w
            .book
            .tabs_of(sid)
            .into_iter()
            .filter(|t| !w.is_ghost(*t))
            .collect();
        let Some(space) = w.book.space(sid) else { return };
        let props = (
            space.name.clone(),
            space.dir.clone(),
            space.machine.clone(),
            space.preset.clone(),
            space.collapsed,
            space.muted,
            space.env.clone(),
        );
        let (target, target_sid, rest) = match ns {
            Some(ns) => {
                let Some(target) = self
                    .wins
                    .iter()
                    .find(|(id, w)| w.ns_id == ns && **id != here && !w.retired)
                    .map(|(id, _)| *id)
                else {
                    return self.error_toast(TITLE, "That window is gone");
                };
                let ghost = self.next_id;
                self.next_id += 1;
                let Some(t) = self.wins.get_mut(&target) else { return };
                let (new, _) = t.book.insert_space(None, TabState::new(ghost));
                (target, new, tabs)
            }
            None => {
                // The space's shown tab opens the new window; the rest follow.
                let Some(first) = tabs.first().copied() else {
                    return self.error_toast(TITLE, "This space has no terminals to move");
                };
                if let Some(w) = win!(self)
                    && w.book.current != first
                {
                    w.show_tab(first);
                }
                if !self.move_tab_to_new_window(event_loop) {
                    return;
                }
                let Some(target) = self.active.filter(|a| *a != here) else {
                    return;
                };
                let Some(new) = self.wins.get(&target).map(|t| t.book.current_space()) else {
                    return;
                };
                (target, new, tabs[1..].to_vec())
            }
        };
        if let Some(space) = self
            .wins
            .get_mut(&target)
            .and_then(|t| t.book.space_mut(target_sid))
        {
            let (name, dir, machine, preset, collapsed, muted, env) = props;
            space.name = name;
            space.dir = dir;
            space.machine = machine;
            space.preset = preset;
            space.collapsed = collapsed;
            space.muted = muted;
            space.env = env;
        }
        for t in rest {
            self.active = Some(here);
            self.tab_to_space(t, target, target_sid);
        }
        // What's left here is the placeholder of an emptied space.
        self.active = Some(here);
        if self
            .wins
            .get(&here)
            .is_some_and(|w| w.book.space(sid).is_some())
        {
            self.close_space(event_loop, here, sid, false);
        }
        if let Some(t) = self.wins.get_mut(&target) {
            if t.book.current_space() != target_sid
                && let Some(tab) = t.book.space_tab(target_sid)
            {
                t.show_tab(tab);
            }
            if !no_activate() {
                t.window.focus_window();
            }
        }
        self.active = Some(target);
        self.sync_projects(true);
        self.redraw_all();
    }

    /// Other windows a space can go to, then New Window.
    fn move_space_picker(&mut self) {
        let Some(here) = self.active else { return };
        let mut wins: Vec<(usize, String)> = self
            .wins
            .iter()
            .filter(|(id, w)| {
                **id != here
                    && Some(**id) != self.quick
                    && !w.retired
                    && w.closed_until.is_none()
                    && !w.empty
            })
            .map(|(_, w)| (w.ns_id, w.window.title()))
            .collect();
        wins.sort();
        let mut entries = vec![popup::Entry::heading("Move space to")];
        for (ns, title) in wins {
            entries.push(popup::Entry::item(title, Action::MoveSpaceToWindow(Some(ns))));
        }
        entries.push(popup::Entry::item("New Window", Action::MoveSpaceToWindow(None)));
        self.place_popup(entries, true, None);
    }
}
