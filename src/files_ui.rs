// Window-side Files commands; filesystem navigation lives in filebrowser.
impl App {
    fn files_action(&mut self, action: chrome::FilesAction) {
        use chrome::FilesAction as F;
        let Some(w) = win!(self) else { return };
        let sid = w.book.current_space();
        if w.book.space(sid).is_some_and(|s| s.machine.is_some()) {
            return;
        }
        let home = w.space_cwd(sid);
        let Some(view) = w.panel_slot(panels::Kind::Files).as_mut() else {
            return;
        };
        let selected = view.rows.get(view.selected).map(|r| r.path.clone());
        let browser = view.browsers.entry(sid).or_default();
        let current = browser.current().map(PathBuf::from);
        if action == F::Duplicate {
            if let Some(path) = selected {
                let wid = w.window.id();
                self.run_local(wid, "Duplicate", move || {
                    let dest = filebrowser::duplicate_path(&path)?;
                    filebrowser::copy_to(&path, &dest)?;
                    Ok(dest.display().to_string())
                });
            }
            return;
        }
        let ask = match action {
            F::ChildFile => Some(("New file in selected folder", String::new())),
            F::ChildFolder => Some(("New folder in selected folder", String::new())),
            F::CopyTo => Some(("Copy to folder or new path", String::new())),
            F::MoveTo => Some(("Move to folder or new path", String::new())),
            F::SearchText => Some((
                "Search text in this folder (empty clears)",
                if browser.text_search {
                    browser.filter.clone()
                } else {
                    String::new()
                },
            )),
            F::Path => Some((
                "Go to folder",
                current
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            )),
            F::Filter => Some((
                "Find paths in this folder (empty clears)",
                if browser.text_search {
                    String::new()
                } else {
                    browser.filter.clone()
                },
            )),
            F::NewFile => Some(("New file name", String::new())),
            F::NewFolder => Some(("New folder name", String::new())),
            F::Rename => selected.as_ref().map(|p| {
                (
                    "Rename selected item",
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                )
            }),
            _ => None,
        };
        if let Some((label, value)) = ask {
            view.pending = current.map(|root| (sid, root, selected));
            w.palette = Some(palette::Palette::asking(
                label.into(),
                value,
                palette::Answer::Files(action),
            ));
            w.window.request_redraw();
            return;
        }
        let result = match action {
            F::Back => {
                browser.back();
                Ok(())
            }
            F::Forward => {
                browser.forward();
                Ok(())
            }
            F::Up => current
                .as_ref()
                .and_then(|p| p.parent())
                .map(|p| browser.visit(p))
                .unwrap_or(Ok(())),
            F::Home => home.as_ref().map(|p| browser.visit(p)).unwrap_or(Ok(())),
            F::Hidden => {
                browser.hidden = !browser.hidden;
                Ok(())
            }
            F::CopyPath => {
                if let Some(path) = selected {
                    pbcopy(&path.to_string_lossy());
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            self.error_toast("Files", &e);
        } else if let Some(w) = win!(self) {
            w.refresh_panels();
        }
    }
    fn files_answer(&mut self, action: chrome::FilesAction, value: &str) {
        use chrome::FilesAction as F;
        let Some(w) = win!(self) else { return };
        let sid = w.book.current_space();
        if w.book.space(sid).is_some_and(|s| s.machine.is_some()) {
            return;
        }
        let Some(view) = w.panel_slot(panels::Kind::Files).as_mut() else {
            return;
        };
        let Some((origin, expected, selected)) = view.pending.take() else {
            return;
        };
        if origin != sid || view.root.as_ref() != Some(&expected) {
            self.error_toast("Files", "The folder changed; try the action again");
            return;
        }
        let browser = view.browsers.entry(sid).or_default();
        let Some(root) = browser.current().map(PathBuf::from) else {
            return;
        };
        let result = match action {
            F::Path => {
                let path = worktree::expand(value);
                browser.visit(&if path.is_absolute() {
                    path
                } else {
                    root.join(path)
                })
            }
            F::CopyTo | F::MoveTo => {
                let Some(from) = selected else { return };
                if value.is_empty() {
                    return;
                }
                let dest = worktree::expand(value);
                let mut dest = if dest.is_absolute() {
                    dest
                } else {
                    root.join(dest)
                };
                if dest.is_dir() {
                    let Some(name) = from.file_name() else { return };
                    dest.push(name);
                }
                let wid = w.window.id();
                self.transfer(wid, from, dest, action == F::MoveTo);
                return;
            }
            F::ChildFile | F::ChildFolder => selected
                .filter(|p| p.is_dir())
                .ok_or_else(|| "Choose a folder".to_string())
                .and_then(|dir| {
                    filebrowser::create(&dir, value, action == F::ChildFolder)?;
                    view.open.insert(dir);
                    Ok(())
                }),
            F::Filter | F::SearchText => {
                browser.text_search = action == F::SearchText;
                view.scroll = 0;
                view.selected = 0;
                view.keyboard = !value.is_empty();
                browser.filter = value.into();
                Ok(())
            }
            F::NewFile | F::NewFolder => filebrowser::create(&root, value, action == F::NewFolder),
            F::Rename => selected
                .ok_or_else(|| "Select an item first".to_string())
                .and_then(|from| {
                    let dest = filebrowser::child(from.parent().unwrap_or(&root), value)?;
                    filebrowser::rename(&from, &dest)
                }),
            _ => Ok(()),
        };
        if let Err(e) = result {
            self.error_toast("Files", &e);
        } else if let Some(w) = win!(self) {
            w.refresh_panels();
        }
    }
    fn files_key(&mut self, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey as N;
        let text = self.modifiers.shift_key();
        let find = if cfg!(target_os = "macos") {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        let Some(w) = win!(self) else { return false };
        let sid = w.book.current_space();
        let Some(view) = w
            .panel_slot(panels::Kind::Files)
            .as_mut()
            .filter(|v| v.keyboard)
        else {
            return false;
        };
        match &event.logical_key {
            Key::Character(c) if find && c.eq_ignore_ascii_case("f") => {
                self.files_action(if text {
                    chrome::FilesAction::SearchText
                } else {
                    chrome::FilesAction::Filter
                })
            }
            Key::Named(N::Escape) => {
                view.browsers.entry(sid).or_default().filter.clear();
                view.keyboard = false;
                w.refresh_panels();
            }
            Key::Named(N::ArrowDown | N::ArrowUp | N::Home | N::End) => {
                view.selected = match &event.logical_key {
                    Key::Named(N::Home) => 0,
                    Key::Named(N::End) => view.rows.len().saturating_sub(1),
                    Key::Named(N::ArrowUp) => view.selected.saturating_sub(1),
                    _ => (view.selected + 1).min(view.rows.len().saturating_sub(1)),
                };
                view.scroll = view.selected.saturating_sub(5);
                w.window.request_redraw();
            }
            Key::Named(N::Backspace | N::ArrowLeft) => self.files_action(chrome::FilesAction::Up),
            Key::Named(N::Enter | N::ArrowRight) => {
                if let Some(row) = view.rows.get(view.selected).cloned() {
                    if row.dir {
                        let result = view.browsers.entry(sid).or_default().visit(&row.path);
                        if let Err(e) = result {
                            self.error_toast("Files", &e);
                        } else if let Some(w) = win!(self) {
                            w.refresh_panels();
                        }
                    } else {
                        view.keyboard = false;
                        self.open_editor_at(&row.path.to_string_lossy(), row.line);
                    }
                }
            }
            _ => {
                view.keyboard = false;
                return false;
            }
        }
        true
    }
}
impl App {
    fn file_command(&mut self, target: menu::FileTarget, op: menu::FileOp) {
        use menu::FileOp::*;
        let Some(w) = win!(self) else { return };
        if w.window.id() != target.window
            || w.book.current_space() != target.space
            || w.book
                .space(target.space)
                .is_none_or(|s| s.machine.is_some())
        {
            return;
        }
        let project = w.space_cwd(target.space);
        let Some(view) = w.panel_slot(target.kind).as_mut() else {
            return;
        };
        if view.root.as_ref() != Some(&target.root) {
            return;
        }
        let Some(index) = view
            .rows
            .iter()
            .position(|row| row.path == target.path && row.line == target.line)
        else {
            return;
        };
        let path = target.path;
        let dir = view.rows[index].dir;
        let parent = path.parent().unwrap_or(&target.root);
        let folder = if dir { path.as_path() } else { parent };
        view.selected = index;
        match op {
            OpenWorkspace => self.open_member(target.space, path),
            Markdown => {
                view.keyboard = false;
                let Ok(exe) = std::env::current_exe() else {
                    self.error_toast("Markdown", "Cannot locate ring");
                    return;
                };
                let (Some(exe), Some(file)) = (exe.to_str(), path.to_str()) else {
                    self.error_toast("Markdown", "Expected a UTF-8 path");
                    return;
                };
                let cmd = format!(
                    "{} markdown {}",
                    panels::shell_quote(exe),
                    panels::shell_quote(file)
                );
                if let Err(e) = self.peek_command(&cmd, parent.to_owned(), "Markdown") {
                    self.error_toast("Markdown", &e);
                }
            }
            Copy => pbcopy(&path.to_string_lossy()),
            Relative => {
                let relative = project
                    .as_ref()
                    .and_then(|p| path.strip_prefix(p).ok())
                    .or_else(|| path.strip_prefix(&target.root).ok())
                    .unwrap_or(&path);
                pbcopy(&relative.to_string_lossy());
            }
            Reveal => {
                let mut cmd = os::open_command();
                if cfg!(target_os = "macos") {
                    cmd.arg("-R").arg(&path);
                } else {
                    cmd.arg(parent);
                }
                if let Err(e) = cmd.spawn() {
                    self.error_toast("Reveal", &e.to_string());
                }
            }
            Terminal => {
                if let Err(e) = self.new_tab(folder.to_owned(), None, false) {
                    self.error_toast("Terminal", &e);
                }
            }
            Rename => self.files_action(chrome::FilesAction::Rename),
            Trash => {
                // The listed folder and anything holding the space's project
                // folder stay: the panel and the space are built on them.
                // Compared as real paths: the project may be reached through
                // a link (/var vs /private/var) while the rows are resolved.
                let real = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
                let victim = real(&path);
                if real(&target.root).starts_with(&victim)
                    || project.as_deref().is_some_and(|p| real(p).starts_with(&victim))
                {
                    self.error_toast("Move to Trash", "This folder holds the project or the panel");
                    return;
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let what = if dir { "folder" } else { "file" };
                let info = format!(
                    "The {what} “{name}” goes to the Trash, where it can be put back."
                );
                let proxy = self.proxy.clone();
                let wid = target.window;
                os::confirm_required(
                    &w.window,
                    &format!("Move “{name}” to the Trash?"),
                    &info,
                    "Move to Trash",
                    move || {
                        let (proxy, path, name) = (proxy.clone(), path.clone(), name.clone());
                        std::thread::spawn(move || {
                            let result = os::trash(&path).map(|()| name);
                            let _ = proxy
                                .send_event(UserEvent::LocalOperation(wid, "Move to Trash", result));
                        });
                    },
                );
            }
            FileAction(action) => self.files_action(action),
            Review(review) => self.git_view(review, Some(&path)),
            Open if !dir => {
                view.keyboard = false;
                self.open_editor_at(&path.to_string_lossy(), target.line)
            }
            Open | Find | SearchText => {
                let browser = view.browsers.entry(target.space).or_default();
                if let Err(e) = browser.visit(&path) {
                    self.error_toast("Files", &e);
                    return;
                }

                w.refresh_panels();
                if op != Open {
                    self.files_action(if op == Find {
                        chrome::FilesAction::Filter
                    } else {
                        chrome::FilesAction::SearchText
                    });
                }
            }
            Stage | Unstage => {
                let proxy = self.proxy.clone();
                let repo = view.repo_of(&path).map(|r| r.path.clone());
                let root = repo.unwrap_or(target.root);
                std::thread::spawn(move || {
                    let result = panels::change_index(&root, &path, op == Stage);
                    let _ = proxy.send_event(UserEvent::IndexChanged(target.window, result));
                });
            }
        }
    }
}

impl App {
    fn run_local(
        &self,
        wid: WindowId,
        title: &'static str,
        task: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        let tx = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = tx.send_event(UserEvent::LocalOperation(wid, title, task()));
        });
    }

    fn transfer(&self, wid: WindowId, from: PathBuf, to: PathBuf, moving: bool) {
        self.run_local(wid, if moving { "Move" } else { "Copy" }, move || {
            if moving {
                filebrowser::move_to(&from, &to)?;
            } else {
                filebrowser::copy_to(&from, &to)?;
            }
            Ok(to.display().to_string())
        });
    }

    fn drop_in_files(&mut self, path: &std::path::Path) -> bool {
        let Some(w) = win_ref!(self) else {
            return false;
        };
        let Some(view) = w.files.as_ref() else {
            return false;
        };
        let hit = self.ui_hit().map(|(_, ui)| ui);
        let row = match hit {
            Some(Ui::PanelRow(panels::Kind::Files, i)) => view.rows.get(i),
            Some(Ui::Files(_) | Ui::Grip(dock::Block::Files)) => None,
            _ => return false,
        };
        let Some(root) = view.root.as_ref().filter(|_| {
            w.book
                .space(w.book.current_space())
                .is_some_and(|s| s.machine.is_none())
        }) else {
            self.error_toast("Files", "Choose a local folder first");
            return true;
        };
        let folder = row
            .and_then(|r| {
                if r.dir {
                    Some(r.path.as_path())
                } else {
                    r.path.parent()
                }
            })
            .unwrap_or(root);
        if let Some(name) = path.file_name() {
            self.transfer(w.window.id(), path.to_owned(), folder.join(name), false);
        }
        true
    }

    fn project_search(&mut self, text: bool) {
        let Some(w) = win!(self) else { return };
        let sid = w.book.current_space();
        let Some(root) = w
            .space_cwd(sid)
            .filter(|_| w.book.space(sid).is_some_and(|s| s.machine.is_none()))
        else {
            self.error_toast("Search", "Open a local workspace first");
            return;
        };
        let view = w.files.get_or_insert_with(PanelView::default);
        let browser = view.browsers.entry(sid).or_default();
        if let Err(e) = browser.visit(&root) {
            self.error_toast("Files", &e);
            return;
        }
        view.root = Some(root);
        view.open.clear();
        w.relayout();
        w.refresh_panels();
        self.files_action(if text {
            chrome::FilesAction::SearchText
        } else {
            chrome::FilesAction::Filter
        });
    }

    fn jump_workspace(&mut self) {
        let mut places = Vec::new();
        for (wid, w) in self.open_windows() {
            for s in &w.book.spaces {
                let Some(tab) = w.book.space_tab(s.id) else {
                    continue;
                };
                let dir = w.space_cwd(s.id);
                let branch = s
                    .machine
                    .clone()
                    .or_else(|| dir.as_deref().and_then(sidebar::git_branch));
                let mut title = w.space_label(s.id);
                if let Some(b) = branch.filter(|b| b != &title) {
                    title.push_str(" · ");
                    title.push_str(&b);
                }
                let mut detail = dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                if s.machine.is_none()
                    && let Some(path) = &dir
                    && let Ok(record) = checkpoint::get(path)
                {
                    if !record.status.is_empty() {
                        title.push_str(" · ");
                        title.push_str(&record.status);
                    }
                    if !record.note.is_empty() {
                        detail = format!("{} · {}", record.note.replace(['\n', '\r'], " "), detail);
                    }
                }
                places.push(palette::Place {
                    title,
                    detail,
                    tab: Some(tab),
                    to: sidebar::Click::Window(*wid),
                    icon: None,
                });
            }
        }
        if let Some(w) = win!(self) {
            w.palette = Some(palette::Palette::goto(places));
            w.window.request_redraw();
        }
    }

    fn git_root(&self, path: Option<&std::path::Path>) -> Result<PathBuf, String> {
        let w = win_ref!(self).ok_or("No window")?;
        let sid = w.book.current_space();
        if w.book.space(sid).is_none_or(|s| s.machine.is_some()) {
            return Err("Select a local workspace".into());
        }
        let dir = path
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .or_else(|| w.space_cwd(sid))
            .ok_or("Open a repository first")?;
        let several = path.is_none() && taskfolder::read(&dir).is_some();
        let e = match several {
            true => String::new(),
            false => match worktree::toplevel(&dir) {
                Ok(top) => return Ok(top),
                Err(e) => e,
            },
        };
        // A folder with several repositories: the one picked in Changes,
        // or the only one it can be about.
        let repos = match path {
            Some(_) => Vec::new(),
            None => taskfolder::repos(&dir),
        };
        let view = w.changes.as_ref().filter(|v| !v.repos.is_empty());
        if let Some(picked) = view.and_then(|v| v.repo.clone()) {
            return Ok(picked);
        }
        let mut changed = view.iter().flat_map(|v| &v.repos).filter(|r| r.files > 0);
        match (changed.next(), changed.next(), &repos[..]) {
            (Some(one), None, _) => Ok(one.path.clone()),
            (_, _, [one]) => Ok(dir.join(one)),
            (_, _, []) => Err(e),
            _ => Err("Pick a repository in Changes first".into()),
        }
    }

    /// The repositories a commit or a push is for: with several in the
    /// folder all of them, unless one is picked. Their folder comes first.
    fn git_roots(&self) -> Result<(PathBuf, Vec<PathBuf>), String> {
        let view = win_ref!(self).and_then(|w| w.changes.as_ref());
        if let Some(v) = view.filter(|v| v.several())
            && let Some(dir) = &v.root
        {
            return Ok((dir.clone(), v.repos.iter().map(|r| r.path.clone()).collect()));
        }
        self.git_root(None).map(|root| (root.clone(), vec![root]))
    }

    /// What a commit takes now.
    fn commit_batch(&self) -> Result<gitreview::Batch, String> {
        let (dir, mut roots) = self.git_roots()?;
        match roots.len() {
            1 => Ok(gitreview::Batch::staged(roots.remove(0))),
            _ => gitreview::Batch::plan(&dir, &roots),
        }
    }

    fn git_view(&mut self, review: gitreview::Review, path: Option<&std::path::Path>) {
        use gitreview::Review as R;
        // Diffs show in the review, where they can be staged and commented.
        let only = match review {
            R::Staged | R::FileStaged => Some("--staged"),
            R::Unstaged | R::FileUnstaged => Some("--unstaged"),
            R::File => Some(""),
            _ => None,
        };
        let result = self.git_root(path).and_then(|root| match only {
            Some(option) => self.review(option, path, root, true),
            None => {
                let cmd = gitreview::command(review, path)?;
                self.peek_command(&cmd, root, "Git")
            }
        });
        if let Err(e) = result {
            self.error_toast("Git", &e);
        }
    }

    /// `ring review`: over the tab (peek), or in a tab of its own.
    fn review(
        &mut self,
        options: &str,
        file: Option<&std::path::Path>,
        root: PathBuf,
        peek: bool,
    ) -> Result<(), String> {
        let mut argv = vec!["ring".to_string(), "review".to_string()];
        argv.extend(options.split_whitespace().map(String::from));
        if let Some(f) = file {
            argv.push("--".into());
            argv.push(f.to_str().ok_or("File name is not UTF-8")?.to_string());
        }
        if !peek {
            self.open_tool(argv, "Review".into(), root);
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        argv[0] = exe.to_string_lossy().into_owned();
        let words: Vec<String> = argv.iter().map(|a| panels::shell_quote(a)).collect();
        let name = file
            .and_then(|f| f.file_name())
            .map_or("Review".into(), |n| n.to_string_lossy().into_owned());
        self.peek_command(&words.join(" "), root, &name)
    }

    fn review_changes(&mut self, options: &str) {
        let result = self
            .git_root(None)
            .and_then(|root| self.review(options, None, root, false));
        if let Err(e) = result {
            self.error_toast("Review", &e);
        }
    }

    /// `ring conflicts`: what a merge or rebase stopped at, at this file.
    fn review_conflicts(&mut self, file: Option<&std::path::Path>) {
        let root = match self.git_root(file).or_else(|_| self.git_root(None)) {
            Ok(root) => root,
            Err(e) => return self.error_toast("Conflicts", &e),
        };
        let mut argv = vec!["ring".to_string(), "conflicts".to_string()];
        if let Some(f) = file {
            let Some(f) = f.to_str() else {
                return self.error_toast("Conflicts", "File name is not UTF-8");
            };
            argv.extend(["--".to_string(), f.to_string()]);
        }
        self.open_tool(argv, "Conflicts".into(), root);
    }

    /// `ring pr`: the branch's pull request, or the one with this number.
    fn pull_request(&mut self, number: &str) {
        match self.git_root(None) {
            Ok(root) => self.open_pull(number, root),
            Err(e) => self.error_toast("Pull request", &e),
        }
    }

    /// The same for the repository in `root`, also with an address.
    fn open_pull(&mut self, which: &str, root: PathBuf) {
        let mut argv = vec!["ring".to_string(), "pr".to_string()];
        argv.extend(which.split_whitespace().map(String::from));
        self.open_tool(argv, "Pull request".into(), root);
    }

    fn ask_git_commit(&mut self) {
        self.ask_commit_message(String::new());
    }

    fn ask_commit_message(&mut self, message: String) {
        let batch = match self.commit_batch() {
            Ok(b) => b,
            Err(e) => return self.error_toast("Git", &e),
        };
        let what = if batch.all { "all" } else { "staged" };
        let title = match batch.roots.len() {
            1 if !batch.all => "Commit staged changes · message".into(),
            1 => format!("Commit all changes in {} · message", batch.names()),
            n => format!("Commit {what} changes in {n} repositories · message"),
        };
        if let Some(w) = win!(self) {
            let to = palette::Answer::Commit(w.book.current_space());
            w.palette = Some(palette::Palette::asking(title, message, to));
            w.window.request_redraw();
        }
    }

    fn confirm_git_commit(&mut self, sid: workspace::SpaceId, message: String) {
        let Some(w) = win_ref!(self).filter(|w| w.book.current_space() == sid) else {
            return;
        };
        let batch = match self.commit_batch() {
            Ok(b) => b,
            Err(e) => {
                self.error_toast("Git", &e);
                return;
            }
        };
        let title = match batch.all {
            true => "Nothing is staged. Commit everything that changed?",
            false => "Commit all staged changes?",
        };
        let mut place = batch.dir.display().to_string();
        if batch.all || batch.roots.len() > 1 {
            place.push_str(&format!("\n{}", batch.names()));
        }
        let wid = w.window.id();
        let tx = self.proxy.clone();
        os::confirm_required(
            &w.window,
            title,
            &format!("{place}\n\n{message}"),
            "Commit",
            move || {
                let _ = tx.send_event(UserEvent::CommitStaged(wid, batch.clone(), message.clone()));
            },
        );
    }
}

impl App {
    fn confirm_git_sync(&mut self, action: gitreview::Sync) {
        let Some(w) = win_ref!(self) else { return };
        let found = self.git_roots().and_then(|(dir, roots)| match &roots[..] {
            [one] => pr::local::sync(one, action).map(|p| (vec![p], Vec::new())),
            _ => gitreview::sync_all(&dir, &roots, action),
        });
        let (plans, not) = match found {
            Ok(found) => found,
            Err(e) => {
                self.error_toast("Git", &e);
                return;
            }
        };
        let title = match &plans[..] {
            [one] => one.question(),
            all => format!("{} {} repositories?", action.label(), all.len()),
        };
        let mut info: Vec<String> = plans.iter().map(|p| p.description()).collect();
        if !not.is_empty() {
            info.push(format!("Left out:\n{}", not.join("\n")));
        }
        let tx = self.proxy.clone();
        let wid = w.window.id();
        os::confirm_required(
            &w.window,
            &title,
            &info.join("\n\n"),
            action.label(),
            move || {
                let _ = tx.send_event(UserEvent::GitSync(wid, plans.clone()));
            },
        );
    }
}

impl App {
    /// The shell agents are found and run through (interactive login, so
    /// PATH from rc files counts even when launched from the Dock).
    fn login_shell(&self) -> PathBuf {
        let sh = shell::resolve_shell(&self.user.config.shell);
        if sh
            .file_name()
            .is_some_and(|n| matches!(n.to_str(), Some("zsh" | "bash" | "sh")))
        {
            sh
        } else {
            // fish/nu/elvish don't take `-lic` scripts: zsh where it is
            // (always on macOS), else sh.
            let zsh = PathBuf::from("/bin/zsh");
            if zsh.exists() {
                zsh
            } else {
                PathBuf::from("/bin/sh")
            }
        }
    }

    /// Agents that can be started, in the "+" menu's order, profiles of
    /// agents.toml among them (empty until found).
    fn installed_agents(&self) -> Vec<profiles::Listed> {
        let found = self.found_agents();
        let all = profiles::listed(&profiles::load().0, Some(&found));
        match found.is_empty() {
            true => Vec::new(),
            false => all.into_iter().filter(|l| l.there).collect(),
        }
    }

    /// The agents' own programs in the PATH (none until found).
    fn found_agents(&self) -> Vec<String> {
        let found = self.agents_found.lock().ok().and_then(|f| f.clone());
        found.unwrap_or_default()
    }

    /// An agent in a new tab of the current space, in `cwd`, that gets
    /// `task` as its first message once its output settles.
    fn start_agent_task(&mut self, agent: &str, task: String, cwd: PathBuf) -> Result<(), String> {
        let (all, bad) = profiles::load();
        let name = profiles::name_of(&all, agent);
        let own = all.iter().any(|p| p.id == agent);
        profiles::pick((all, bad), agent)?;
        let run = daemon::proto::Run {
            argv: match own {
                true => profiles::exec_words(agent),
                false => vec![agent.to_string()],
            },
            task: Some(task),
            ready_quiet: true,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            name: Some(name),
            window: true,
            notify: false,
            answer_now: true,
            ..Default::default()
        };
        let client = self.core_client()?;
        let proxy = self.proxy.clone();
        let wid = self.active;
        std::thread::spawn(move || {
            let id = client
                .call(daemon::proto::Op::Run(run))
                .map_err(|e| e.message)
                .and_then(|v| {
                    v["id"]
                        .as_str()
                        .map(String::from)
                        .ok_or_else(|| "the core started nothing".to_string())
                });
            let _ = proxy.send_event(UserEvent::TemplateStarted(id, wid, cwd, false));
        });
        Ok(())
    }

    /// A paused merge/rebase/cherry-pick/revert goes to an agent with what
    /// Git reports; with no agent named, the installed ones are offered.
    fn resolve_conflicts(&mut self, agent: Option<&str>) {
        const TITLE: &str = "Resolve conflicts";
        let root = match self.git_root(None) {
            Ok(root) => root,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let git = |args: &[&str]| -> Result<Vec<u8>, String> {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(out.stdout)
            } else {
                Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
            }
        };
        let found = git(&["rev-parse", "--absolute-git-dir"]).and_then(|dir| {
            let dir = PathBuf::from(String::from_utf8_lossy(&dir).trim());
            let status = git(&["--no-optional-locks", "status", "--porcelain=v1", "-z"])?;
            Ok((agenttask::paused_op(&dir), status))
        });
        let (op, status) = match found {
            Ok(found) => found,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let files = agenttask::conflicts(&status);
        let Some(op) = op else {
            let why = if files.is_empty() {
                "No merge, rebase or cherry-pick is waiting here."
            } else {
                "Files are unmerged, but no merge, rebase or cherry-pick is in progress."
            };
            return self.error_toast(TITLE, why);
        };
        let installed = self.installed_agents();
        let agent = match agent {
            Some(agent) => agent.to_string(),
            None if installed.len() == 1 => installed[0].id.clone(),
            None if installed.is_empty() => {
                return self.error_toast(TITLE, "No coding agent was found on this Mac.");
            }
            None => {
                let mut entries = vec![popup::Entry::heading("Resolve conflicts with")];
                for l in installed {
                    let mut e =
                        popup::Entry::item(l.name, Action::ResolveConflicts(Some(l.id)));
                    e.icon = icons::find(&l.agent);
                    entries.push(e);
                }
                return self.place_popup(entries, true, None);
            }
        };
        let task = agenttask::conflict_prompt(op, &root, &files);
        if let Err(e) = self.start_agent_task(&agent, task, root) {
            self.error_toast(TITLE, &e);
        }
    }

    /// Asks an installed agent's non-interactive mode for a commit subject
    /// from the staged diff, then opens the commit prompt with it.
    fn draft_commit(&mut self) {
        const TITLE: &str = "Draft commit message";
        let batch = match self.commit_batch() {
            Ok(batch) => batch,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let installed = self.found_agents();
        let Some(agent) = agenttask::HEADLESS
            .iter()
            .find(|a| installed.iter().any(|i| i == *a))
            .map(|a| a.to_string())
        else {
            return self.error_toast(TITLE, "Needs Claude Code or Codex installed.");
        };
        let Some(w) = win_ref!(self) else { return };
        let (wid, sid) = (w.window.id(), w.book.current_space());
        let shell = self.login_shell();
        let proxy = self.proxy.clone();
        self.push_toast(
            "Drafting commit message".into(),
            {
                let what = if batch.all { "whole" } else { "staged" };
                format!("{} reads the {what} diff", agents::display_name(&agent))
            },
            "working",
            None,
        );
        std::thread::spawn(move || {
            let result = (|| {
                let (stat, diff) = batch.diff()?;
                if stat.trim().is_empty() {
                    return Err("Nothing is staged.".to_string());
                }
                let prompt = agenttask::commit_prompt(&stat, &diff);
                let limit = Duration::from_secs(120);
                let reply = agenttask::ask_headless(&shell, &agent, &prompt, &batch.dir, limit)?;
                agenttask::parse_subject(&reply)
                    .ok_or_else(|| "The agent gave no subject.".to_string())
            })();
            let _ = proxy.send_event(UserEvent::CommitDraft(wid, sid, result));
        });
    }

    /// The drafted subject in the usual commit prompt, to edit or accept.
    fn commit_drafted(&mut self, wid: WindowId, sid: workspace::SpaceId, result: Result<String, String>) {
        let message = match result {
            Ok(message) => message,
            Err(e) => return self.error_toast("Couldn't draft a commit message", &e),
        };
        let Some(w) = self.wins.get_mut(&wid).filter(|w| w.book.current_space() == sid) else {
            return;
        };
        // Don't take over something the user opened meanwhile.
        if w.palette.is_some() {
            return self.push_toast("Commit message drafted".into(), message, "done", None);
        }
        self.active = Some(wid);
        self.ask_commit_message(message);
    }
}

fn pane_agent(p: &Pane, infos: &[daemon::proto::Info]) -> Option<String> {
    p.status
        .as_ref()
        .map(|s| s.app.clone())
        .filter(|a| !a.is_empty())
        .or_else(|| pane_program(p, infos))
        .map(|a| a.rsplit('/').next().unwrap_or(&a).to_string())
        .filter(|a| agents::is_agent(a))
}

/// The profile of agents.toml a pane's agent was started with.
fn pane_profile(p: &Pane) -> Option<String> {
    let chat = p.term.chat.as_ref();
    let id = match chat {
        Some(c) => c.profile.as_str(),
        None => profiles::in_command(&p.launch.command)?,
    };
    (!id.is_empty()).then(|| id.to_string())
}

/// Continuing an agent's work elsewhere: in a fork (a new worktree) or
/// with another agent in the same folder. The new session gets the end of
/// the old one's terminal as its first message; the old one keeps running.
impl App {
    /// The agent in pane `pane` (else the focused pane) and the end of its
    /// terminal; an error to show when it runs none.
    fn agent_session(&self, pane: Option<u64>) -> Result<(PaneId, String, String), String> {
        let w = win_ref!(self).ok_or("No window")?;
        let id = pane.unwrap_or(w.focused);
        let p = w.panes.get(&id).ok_or("That terminal is gone")?;
        let agent = pane_agent(p, &self.core_infos).ok_or("No coding agent runs in this terminal")?;
        let agent = pane_profile(p).unwrap_or(agent);
        let text = agenttask::transcript_tail(&p.term.recent_text(2000), agenttask::TRANSCRIPT_BUDGET);
        if text.is_empty() {
            return Err("The terminal is empty: nothing to carry over".into());
        }
        Ok((id, agent, text))
    }

    /// A new worktree from the space's checkout (branch `<name>-fork`)
    /// opens as a space and the same agent starts there with the context.
    fn fork_agent(&mut self, pane: Option<u64>) {
        const TITLE: &str = "Fork agent";
        let (_, agent, transcript) = match self.agent_session(pane) {
            Ok(s) => s,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let Some(w) = win_ref!(self) else { return };
        let sid = w.book.current_space();
        if w.book.space(sid).is_some_and(|s| s.machine.is_some()) {
            return self.error_toast(TITLE, "Forking works on local projects only.");
        }
        let Some(folder) = self.space_folder() else {
            return self.error_toast(TITLE, "This space has no folder.");
        };
        let root = match worktree::toplevel(&folder) {
            Ok(r) => r,
            Err(_) => return self.error_toast(TITLE, "This space's folder isn't in a git repository."),
        };
        let base = match worktree::current_branch(&root) {
            Ok(Some(b)) => b,
            Ok(None) => return self.error_toast(TITLE, "The checkout has no branch (detached HEAD)."),
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let stem = format!("{}-fork", worktree::slug(&base));
        let branch = (1..100)
            .map(|n| if n == 1 { stem.clone() } else { format!("{stem}-{n}") })
            .find(|b| !worktree::branch_exists(&root, b))
            .unwrap_or_else(|| format!("{stem}-{}", std::process::id()));
        let preset = presets::Preset {
            name: branch.clone(),
            dir: root.to_string_lossy().into_owned(),
            machine: None,
            env: Default::default(),
            open_on_launch: false,
            tabs: vec![presets::Tab {
                split: "right".into(),
                panes: vec![String::new()],
                ..Default::default()
            }],
            file: PathBuf::new(),
        };
        // `root` is resolved (/private/var...); compare like with like.
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        let sub = real.strip_prefix(&root).map(PathBuf::from).unwrap_or_default();
        let fork = ForkTask {
            agent,
            sub,
            from: folder,
            base: base.clone(),
            transcript,
        };
        let tree = NewTree {
            branch,
            start: Some(base),
            only: Vec::new(),
            repos: Vec::new(),
        };
        self.create_workspace(preset, root, Some(tree), false, Why::Fork(fork));
    }

    /// Another agent takes over in this space's folder (a new tab); with
    /// none named, the installed ones (but the current) are offered.
    fn hand_off(&mut self, pane: Option<u64>, to: Option<&str>) {
        const TITLE: &str = "Hand off";
        let (_, from, transcript) = match self.agent_session(pane) {
            Ok(s) => s,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        let to = match to {
            Some(a) => a.to_string(),
            None => {
                let mut others = self.installed_agents();
                others.retain(|l| l.id != from);
                if others.is_empty() {
                    return self.error_toast(TITLE, "No other coding agent was found on this Mac.");
                }
                let mut entries = vec![popup::Entry::heading("Hand off to")];
                for l in others {
                    let mut e = popup::Entry::item(l.name, Action::HandOff(pane, Some(l.id)));
                    e.icon = icons::find(&l.agent);
                    entries.push(e);
                }
                return self.place_popup(entries, true, None);
            }
        };
        let Some(dir) = self.space_folder() else {
            return self.error_toast(TITLE, "This space has no folder.");
        };
        if win_ref!(self)
            .and_then(|w| w.book.space(w.book.current_space()))
            .is_some_and(|s| s.machine.is_some())
        {
            return self.error_toast(TITLE, "Hand-off works on local projects only.");
        }
        let name = profiles::name_of(&profiles::load().0, &from);
        let task = agenttask::handoff_prompt(&name, &dir, &transcript);
        if let Err(e) = self.start_agent_task(&to, task, dir) {
            self.error_toast(TITLE, &e);
        }
    }
}
