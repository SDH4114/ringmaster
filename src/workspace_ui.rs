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

/// How long an agent's terminal must be quiet before a first message is put
/// in: it draws its screen first.
const DRAFT_QUIET: Duration = Duration::from_millis(1200);

/// After this long nobody expects a first message to appear any more.
const DRAFT_LIFE: Duration = Duration::from_secs(600);

struct Draft {
    text: String,
    /// When to look at the terminal; None: after its next output.
    look: Option<Instant>,
    until: Instant,
}

/// After output the ports are looked at this much later: a server says
/// that it is up about when it is.
const PORTS_SOON: Duration = Duration::from_millis(700);
/// Not more often than this, however much is printed.
const PORTS_EVERY: Duration = Duration::from_secs(4);
/// While there are servers: one may end without a word.
const PORTS_AGAIN: Duration = Duration::from_secs(30);
const TOTAL_EVERY: Duration = Duration::from_secs(3);

/// What the programs in the terminals use and listen on (`top`), as last
/// seen.
#[derive(Default)]
struct Glance {
    ports: Vec<(PaneId, procs::Port)>,
    /// When to look for ports again, and when that was done.
    ports_due: Option<Instant>,
    ports_seen: Option<Instant>,
    /// The `resources` word of the tab row.
    total: String,
    total_due: Option<Instant>,
    meter: std::sync::Arc<std::sync::Mutex<procs::Meter>>,
}

impl Glance {
    /// A terminal printed something: a server may have started or ended.
    fn printed(&mut self, now: Instant) {
        let soon = now + PORTS_SOON;
        let next = self
            .ports_seen
            .map_or(soon, |t| soon.max(t + PORTS_EVERY));
        self.ports_due = Some(self.ports_due.map_or(next, |t| t.min(next)));
    }

    /// Whether these ports are news.
    fn found(&mut self, ports: Vec<(PaneId, procs::Port)>, now: Instant) -> bool {
        if !ports.is_empty() {
            self.ports_due.get_or_insert(now + PORTS_AGAIN);
        }
        let new = self.ports != ports;
        self.ports = ports;
        new
    }
}

/// The checkout of a new workspace.
fn check_out(
    source: &std::path::Path,
    branch: &str,
    root: &std::path::Path,
    start: &Option<String>,
    only: &[String],
    why: &Why,
) -> Result<PathBuf, String> {
    if let Why::Work(w) = why {
        if let Some(n) = w.pull {
            let hub = pr::hub::of(source);
            return pr::source::check_out(&*hub, source, n, branch, root, only);
        }
        pr::source::refresh(source, start.as_deref().unwrap_or_default());
    }
    worktree::add_from(source, branch, root, start.as_deref(), only)
}

impl App {
    // ---- a branch named after its work ----

    /// A turn began or ended in this chat: a branch that has only a
    /// stand-in for a name gets one from the chat's first message.
    fn name_branch(&mut self, id: PaneId) {
        let Some(w) = self.wins.values().find(|w| w.panes.contains_key(&id)) else {
            return;
        };
        let Some(chat) = w.panes.get(&id).and_then(|p| p.term.chat.as_ref()) else {
            return;
        };
        let space = w.tab_of_pane(id).and_then(|t| w.book.tab(t)).map(|t| t.space);
        let machine = space.and_then(|s| w.book.space(s)).and_then(|s| s.machine.as_ref());
        let root = PathBuf::from(&chat.cwd);
        let branch = sidebar::git_branch_cached(&root).unwrap_or_default();
        if machine.is_some() || !branchname::looks_like_stand_in(&branch) {
            return;
        }
        let first = chat.items.iter().find_map(|i| match &i.kind {
            chat::model::Kind::User { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        });
        let Some(message) = first else { return };
        // The agent may be at its limit now; three turns are enough to try.
        let (tries, busy) = self.naming.entry(root.clone()).or_default();
        if *tries >= 3 || *busy {
            return;
        }
        (*tries, *busy) = (*tries + 1, true);
        let installed = self.found_agents();
        let has = |a: &str| installed.iter().any(|i| i == a);
        let agent = match () {
            _ if has("claude") => Some("claude --model haiku"),
            _ if has("codex") => Some("codex"),
            _ => None,
        };
        let shell = self.login_shell();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let Some(old) = branchname::waiting(&root) else {
                return;
            };
            let limit = Duration::from_secs(60);
            let name = agent
                .and_then(|a| {
                    let prompt = branchname::prompt(&message);
                    agenttask::ask_headless(&shell, a, &prompt, &root, limit).ok()
                })
                .and_then(|reply| branchname::parse(&reply))
                .or_else(|| branchname::from_words(&message));
            let named = name
                .ok_or_else(|| "no name in the message".to_string())
                .and_then(|n| branchname::rename(&root, &old, &n));
            let _ = proxy.send_event(UserEvent::BranchNamed(root, old, named));
        });
    }

    fn on_branch_named(&mut self, root: &std::path::Path, old: &str, name: Result<String, String>) {
        if let Some((_, busy)) = self.naming.get_mut(root) {
            *busy = false;
        }
        let name = match name {
            Ok(name) => name,
            Err(e) => return eprintln!("ring: {}: naming {old}: {e}", root.display()),
        };
        self.naming.remove(root);
        pr::brief::forget(root);
        let real = |d: &std::path::Path| d.canonicalize().ok();
        for w in self.wins.values_mut() {
            for s in &mut w.book.spaces {
                // One the person named keeps that.
                let ours = s.name.as_deref().is_none_or(|n| n == old);
                if ours && s.dir.as_deref().and_then(real) == real(root) {
                    s.name = Some(branchname::title(&name, old));
                }
            }
        }
        self.redraw_all();
    }

    // ---- what the terminals use and serve ----

    /// `ring top`: CPU and memory of every terminal, or their ports.
    fn resources(&mut self, ports: bool) {
        let mut argv = vec!["ring".to_string(), "top".to_string()];
        if ports {
            argv.push("--ports".into());
        }
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Resources".into(), here);
    }

    /// `ring spending`: what agents used, day by day.
    fn spending(&mut self) {
        let argv = vec!["ring".to_string(), "spending".to_string()];
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Spending".into(), here);
    }

    /// `ring schedules`: agents that get a prompt at a time.
    fn schedules(&mut self) {
        let argv = vec!["ring".to_string(), "schedules".to_string()];
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Schedules".into(), here);
    }

    /// `ring extensions`: MCP servers, skills and plugins.
    fn extensions(&mut self, tab: extensions::view::Tab) {
        let argv = ["ring", "extensions", tab.id()].map(String::from).to_vec();
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Extensions".into(), here);
    }

    /// `ring helpers`: what agents started other agents for; at one of them.
    fn helpers(&mut self, at: Option<&str>) {
        let mut argv = vec!["ring".to_string(), "helpers".to_string()];
        argv.extend(at.map(String::from));
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Helpers".into(), here);
    }

    /// A schedule started an agent: it gets a tab in the space of `folder`,
    /// behind the tab the person looks at. Without a window it goes on in
    /// the core and is in the sidebar later.
    fn show_scheduled(&mut self, t: &str, folder: PathBuf) {
        if self.pane_of_terminal(t).is_some() {
            return;
        }
        let holds = |w: &Win| {
            let spaces = w.book.spaces.iter().filter(|s| s.asleep.is_none() && s.machine.is_none());
            let spaces = spaces.filter_map(|s| Some((w.space_cwd(s.id)?, s.id)));
            let ours = spaces.filter(|(d, _)| !w.empty && folder.starts_with(d));
            ours.max_by_key(|(d, _)| d.components().count())
        };
        let open = || self.regular_windows().filter(|(_, w)| !w.retired);
        let place = open()
            .filter_map(|(id, w)| holds(w).map(|(d, sid)| (d.components().count(), *id, sid)))
            .max_by_key(|p| p.0);
        let (wid, sid) = match place {
            Some((_, wid, sid)) => (wid, Some(sid)),
            None => {
                let front = open().find(|(id, _)| self.active == Some(**id));
                let Some((wid, _)) = front.or_else(|| open().next()) else {
                    return;
                };
                (*wid, None)
            }
        };
        let back = self.active.replace(wid);
        let looked_at = win_ref!(self).map(|w| w.book.current);
        if let Some(w) = win!(self)
            && let Some(tab) = sid.and_then(|sid| w.book.space_tab(sid))
        {
            w.show_tab(tab);
        }
        if let Err(e) = self.new_tab(folder, Some(t.to_string()), sid.is_none()) {
            self.error_toast("Couldn't show the agent of a schedule", &e);
        }
        if let (Some(tab), Some(w)) = (looked_at, win!(self)) {
            w.show_tab(tab);
        }
        self.active = back;
        self.redraw_all();
    }

    /// Shows core terminal `t`: where it is open, else in the space of its
    /// folder.
    fn goto_terminal(&mut self, event_loop: &ActiveEventLoop, t: &str) {
        if let Some(id) = self.pane_of_terminal(t) {
            return self.show_pane(id);
        }
        self.refresh_core_infos();
        let shown = match self.undoable_terminals().contains(t) {
            true => Err("It was closed; Undo brings it back.".to_string()),
            false => self.open_terminal_in_space(event_loop, t),
        };
        if let Err(e) = shown {
            self.error_toast("Couldn't show the terminal", &e);
        }
    }

    /// The pane of an open window that shows this terminal of the core.
    fn pane_of_terminal(&self, t: &str) -> Option<PaneId> {
        let mut open = self.open_windows().flat_map(|(_, w)| &w.panes);
        let pane = open.find(|(_, p)| p.pty.core_id() == Some(t));
        pane.map(|(id, _)| *id)
    }

    /// The panes of the space in front.
    fn space_panes(&self) -> Vec<PaneId> {
        let Some(w) = win_ref!(self) else {
            return Vec::new();
        };
        let tabs = w.book.tabs_of(w.book.current_space());
        tabs.into_iter().flat_map(|t| w.panes_of_tab(t)).collect()
    }

    /// The pane of this space that runs the program `argv` asks for.
    fn open_already(&self, argv: &[String], cwd: &std::path::Path) -> Option<PaneId> {
        let w = win_ref!(self)?;
        self.space_panes().into_iter().find(|id| {
            let t = w.panes.get(id).and_then(|p| p.pty.core_id());
            t.and_then(|t| self.core_infos.iter().find(|i| i.id == t))
                .is_some_and(|i| {
                    std::path::Path::new(&i.cwd) == cwd
                        && i.state == "live"
                        && tui::tool::is_open(&i.command, argv)
                })
        })
    }

    /// Every pane with the first program of its terminal.
    fn first_programs(&self) -> Vec<(PaneId, i32)> {
        let panes = self.wins.values().flat_map(|w| &w.panes);
        panes.map(|(id, p)| (*id, p.pty.pid())).collect()
    }

    /// The servers running in these panes now (it takes a few ms).
    fn ports_in(&self, panes: &[PaneId]) -> Vec<u16> {
        let mut terminals = self.first_programs();
        terminals.retain(|(id, _)| panes.contains(id));
        let found = top::ports_of(&terminals).into_iter();
        let mut ports: Vec<u16> = found.map(|(_, p)| p.number).collect();
        ports.dedup();
        ports
    }

    /// Names of the apps a folder or a file here can open in.
    fn open_in_apps(&self) -> Vec<String> {
        let apps = openin::apps(&self.user.config.open_in).into_iter();
        let mut names: Vec<String> = apps.map(|a| a.name).collect();
        names.push(openin::FILES.into());
        names
    }

    /// The space's folder in another app; "" = a menu of the apps and of
    /// the space's pages on the web.
    fn open_in(&mut self, app: &str) {
        let sid = win_ref!(self).map(|w| w.book.current_space());
        let folder = sid.ok_or("No window".into());
        let folder = match folder.and_then(|s| self.checkpoint_folder(s)) {
            Ok(f) => f,
            Err(e) => return self.error_toast("Open In", &e),
        };
        if !app.is_empty() {
            if let Err(e) = openin::open(app, &folder, &self.user.config.open_in) {
                self.error_toast("Open In", &e);
            }
            return;
        }
        let mut entries = vec![popup::Entry::heading("Open the folder in")];
        for a in self.open_in_apps() {
            entries.push(popup::Entry::item(&a, Action::OpenIn(a.clone())));
        }
        let links = self.space_links();
        if !links.is_empty() {
            entries.push(popup::Entry::separator());
            entries.push(popup::Entry::heading("On the web"));
        }
        for (name, link) in links {
            entries.push(popup::Entry::item(&name, Action::OpenLink(link)));
        }
        self.place_popup(entries, false, None);
    }

    /// The space's pages on the web: the issue its branch is for, its pull
    /// request as far as it is known, and what its note links to.
    fn space_links(&self) -> Vec<(String, String)> {
        let sid = win_ref!(self).map(|w| w.book.current_space());
        let Some(folder) = sid.and_then(|s| self.checkpoint_folder(s).ok()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let task = taskfolder::read(&folder);
        for r in task.iter().flat_map(|t| &t.repos) {
            if self.user.config.pull_request_status
                && let pr::brief::Found::Pr(b) = self.pr_brief(&folder.join(r))
            {
                let text = format!("{} {} of {}", b.service().heading(), b.name(), r.display());
                out.push((text, b.url));
            }
        }
        if let (None, Ok(root)) = (task, worktree::toplevel(&folder)) {
            let branch = sidebar::git_branch_cached(&root).unwrap_or_default();
            if let Some((n, url)) = pr::source::issue_page(&root, &branch) {
                out.push((format!("Issue #{n}"), url));
            }
            if self.user.config.pull_request_status
                && let pr::brief::Found::Pr(b) = self.pr_brief(&root)
            {
                out.push((format!("{} {}", b.service().heading(), b.name()), b.url));
            }
        }
        let note = checkpoint::get(&folder).map(|r| r.note);
        for link in openin::links(&note.unwrap_or_default()).into_iter().take(5) {
            if !out.iter().any(|(_, l)| *l == link) {
                out.push((openin::short(&link), link));
            }
        }
        out
    }

    /// Opens a local server in the browser, at the address its terminal
    /// shows.
    fn open_port(&mut self, port: u16) {
        let here = self.space_panes();
        let mut found = top::ports_of(&self.first_programs());
        found.retain(|(_, p)| p.number == port);
        found.sort_by_key(|(id, _)| !here.contains(id));
        let address = self.port_address(port, found.first().map(|(id, _)| *id));
        if let Err(e) = os::open_command().arg(&address).spawn() {
            self.error_toast("Couldn't open the browser", &e.to_string());
        }
    }

    /// The address of the server on `port`, as the terminal of `pane`
    /// printed it.
    fn port_address(&self, port: u16, pane: Option<PaneId>) -> String {
        let pane = pane.and_then(|id| self.wins.values().find_map(|w| w.panes.get(&id)));
        let printed = pane.map(|p| p.term.recent_text(2000)).unwrap_or_default();
        procs::address(port, &printed)
    }

    /// Looks at the programs in the terminals on a thread, when something
    /// that is shown needs it; when to look next.
    fn glance_at_programs(&mut self, now: Instant) -> Option<Instant> {
        let seen = |w: &&Win| !w.occluded && !w.retired && w.closed_until.is_none();
        let cfg = &self.user.config;
        let ports = cfg.sidebar_space_row.contains("ports")
            && self.wins.values().filter(seen).any(|w| w.sidebar_cols > 0);
        let total = cfg.tab_bar_status.contains("resources")
            && self.wins.values().filter(seen).any(|w| w.tab_bar_shown());
        if ports && self.glance.ports_due.is_some_and(|t| now >= t) {
            self.glance.ports_seen = Some(now);
            self.glance.ports_due = None;
            let (terminals, proxy) = (self.first_programs(), self.proxy.clone());
            std::thread::spawn(move || {
                let _ = proxy.send_event(UserEvent::Ports(top::ports_of(&terminals)));
            });
        }
        if total && self.glance.total_due.is_none_or(|t| now >= t) {
            self.glance.total_due = Some(now + TOTAL_EVERY);
            let (terminals, proxy) = (self.first_programs(), self.proxy.clone());
            let meter = self.glance.meter.clone();
            std::thread::spawn(move || {
                let mut meter = meter.lock().unwrap_or_else(|e| e.into_inner());
                let text = top::total(&mut meter, &terminals);
                let _ = proxy.send_event(UserEvent::Resources(text));
            });
        }
        let ports_due = self.glance.ports_due.filter(|_| ports);
        let total_due = self.glance.total_due.filter(|_| total);
        ports_due.into_iter().chain(total_due).min()
    }

    // ---- keeping the computer awake ----

    /// Begins or ends keeping the computer awake while Ringmaster is open.
    fn hold_awake(&mut self) {
        let want = self.user.config.keep_awake == "on";
        if want != self.awake.is_some() {
            self.awake = match want {
                true => os::Awake::hold("Ringmaster is open"),
                false => None,
            };
        }
    }

    /// Sets when the computer may not fall asleep.
    fn keep_awake(&mut self, mode: &str) {
        if !self.on_command_setting("keep_awake", &format!("\"{mode}\"")) {
            return;
        }
        let (title, text) = match mode {
            "agents" => (
                "Awake while agents work",
                "The computer doesn't fall asleep while an agent works. Closing the lid still puts it to sleep.",
            ),
            "on" => (
                "Awake while Ringmaster is open",
                "The computer doesn't fall asleep. Closing the lid still puts it to sleep.",
            ),
            _ => ("May fall asleep", "The computer sleeps when it is set to."),
        };
        self.push_toast(title.into(), text.into(), "idle", None);
    }

    // ---- worktrees that are done with ----

    /// `ring worktrees`: what is in each checkout and which can go. Without
    /// a repository here it shows every project's.
    fn clean_worktrees(&mut self) {
        let argv = vec!["ring".to_string(), "worktrees".to_string()];
        let here = self.git_root(None).ok().or_else(|| self.space_folder());
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        self.open_tool(argv, "Worktrees".into(), here);
    }

    /// Looks through the current space's checkout, then asks whether it
    /// goes, saying what goes with it.
    fn ask_delete_worktree(&mut self) -> bool {
        let Some(w) = win_ref!(self) else { return false };
        let wid = w.window.id();
        if w.book
            .space(w.book.current_space())
            .is_some_and(|s| s.machine.is_some())
        {
            self.error_toast(
                "Worktrees",
                "Worktree management over SSH is not supported yet.",
            );
            return false;
        }
        let Some(dir) = self.space_folder() else {
            return false;
        };
        let terminals = self.terminals_by_folder();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let seen = trees::deletion(&dir, &terminals).map(Box::new);
            let _ = proxy.send_event(UserEvent::WorktreeSeen(wid, seen));
        });
        true
    }

    /// The process of every terminal the windows show, with the folder of
    /// its space.
    fn terminals_by_folder(&self) -> Vec<(PathBuf, i32)> {
        let mut out = Vec::new();
        for w in self.wins.values() {
            for s in w.book.spaces.iter().filter(|s| s.machine.is_none()) {
                let Some(dir) = w.space_cwd(s.id) else {
                    continue;
                };
                let dir = dir.canonicalize().unwrap_or(dir);
                let panes = w.book.tabs_of(s.id);
                let panes = panes.into_iter().flat_map(|t| w.panes_of_tab(t));
                let pids = panes.filter_map(|p| Some(w.panes.get(&p)?.pty.pid()));
                out.extend(pids.map(|pid| (dir.clone(), pid)));
            }
        }
        out
    }

    fn confirm_delete_worktree(
        &mut self,
        wid: WindowId,
        seen: Result<Box<trees::Deletion>, String>,
    ) {
        let d = match seen {
            Ok(d) => d,
            Err(e) => return self.error_toast("This worktree stays", &e),
        };
        let Some(w) = self.wins.get(&wid) else { return };
        let proxy = self.proxy.clone();
        let mut doomed = d.doom;
        let mode = self.user.config.worktree_teardown.as_str();
        if mode == "skip" {
            doomed = doomed.without_scripts();
        }
        let scripts = doomed.scripts();
        if scripts.is_empty() {
            os::confirm_required(&w.window, &d.title, &d.info, d.ok, move || {
                let yes = UserEvent::DeleteWorktree(wid, Box::new(doomed.clone()));
                let _ = proxy.send_event(yes);
            });
            return;
        }
        let info = format!(
            "{}\n\nThe project's teardown script runs first (ringmaster.toml):\n{}",
            d.info,
            scripts.join("\n")
        );
        if mode == "run" {
            os::confirm_required(&w.window, &d.title, &info, d.ok, move || {
                let yes = UserEvent::DeleteWorktree(wid, Box::new(doomed.clone()));
                let _ = proxy.send_event(yes);
            });
            return;
        }
        let ways = [&format!("Run Script and {}", d.ok), "Skip Script"];
        os::confirm_choice(&w.window, &d.title, &info, ways, move |way| {
            let doomed = match way {
                1 => doomed.clone().without_scripts(),
                _ => doomed.clone(),
            };
            let _ = proxy.send_event(UserEvent::DeleteWorktree(wid, Box::new(doomed)));
        });
    }

    /// The teardown script is through. When it failed nothing has ended or
    /// gone yet, and it takes another yes.
    fn torn_down(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        doomed: Box<trees::Doom>,
        result: Result<(), String>,
    ) {
        self.tearing.remove(&doomed.folder);
        let Err(e) = result else {
            return self.delete_worktree(event_loop, wid, doomed);
        };
        let Some(w) = self.wins.get(&wid) else { return };
        let proxy = self.proxy.clone();
        let info = format!("{}\n\nNothing was deleted yet.", e.trim());
        let title = "The teardown script failed. Delete the worktree anyway?";
        os::confirm_required(&w.window, title, &info, "Delete Anyway", move || {
            let doomed = doomed.clone().without_scripts();
            let _ = proxy.send_event(UserEvent::DeleteWorktree(wid, Box::new(doomed)));
        });
    }

    fn delete_worktree(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        mut doomed: Box<trees::Doom>,
    ) {
        if !doomed.scripts().is_empty() {
            let place = doomed.folder.display().to_string();
            // It may take minutes: asked again meanwhile, it isn't run twice.
            let new = self.tearing.insert(doomed.folder.clone());
            let says = if new { "Running" } else { "Still running" };
            self.push_toast(format!("{says} the teardown script"), place, "working", None);
            if !new {
                return;
            }
            let (shell, proxy) = (self.login_shell(), self.proxy.clone());
            std::thread::spawn(move || {
                // From the Dock the app has only the system's short PATH.
                let path = agenttask::login_path(&shell);
                let r = doomed.tear_down(path.as_deref());
                let _ = proxy.send_event(UserEvent::TornDown(wid, doomed, r));
            });
            return;
        }
        // Its terminals end first: what runs in them holds the folder.
        self.close_folder(event_loop, &doomed.folder);
        self.active = Some(wid).filter(|w| self.wins.contains_key(w)).or(self.active);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let r = trees::delete(&doomed);
            let _ = proxy.send_event(UserEvent::WorktreeDeleted(r));
        });
    }

    /// Closes the spaces of a folder, in every window, with their terminals.
    fn close_folder(&mut self, event_loop: &ActiveEventLoop, path: &std::path::Path) {
        let doomed: Vec<(WindowId, workspace::SpaceId)> = self
            .wins
            .iter()
            .flat_map(|(wid, w)| {
                let local = w.book.spaces.iter().filter(|s| s.machine.is_none());
                local
                    .filter(|s| w.space_cwd(s.id).is_some_and(|c| c.starts_with(path)))
                    .map(|s| (*wid, s.id))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (wid, sid) in doomed {
            self.close_space(event_loop, wid, sid, false);
        }
    }

    // ---- new work from an issue, a pull request or a branch ----

    /// `what`: nothing opens the list; `issue/12`, `pull/3`, `branch/x`, a
    /// number or an address goes on with that one, at once when an agent
    /// follows it.
    fn workspace_from(&mut self, what: &str) -> bool {
        let (what, agent) = match what.trim().split_once(' ') {
            Some((w, a)) => (w, Some(a.trim().to_string())),
            None => (what.trim(), None),
        };
        let root = match self.git_root(None) {
            Ok(r) => r,
            Err(e) => {
                self.error_toast("New worktree", &e);
                return false;
            }
        };
        let Some(wid) = self.active else { return false };
        if what.is_empty() {
            self.show_sources(wid, root);
            return true;
        }
        // Picked in the list: no need to ask again.
        let listed = self.sources.take().filter(|s| s.root == root);
        let picked = listed.and_then(|s| self.in_list(&s).into_iter().find(|i| i.what() == what));
        if let Some(item) = picked {
            self.work_on(&root, &item, agent.as_deref());
            return true;
        }
        let (what, proxy) = (what.to_string(), self.proxy.clone());
        std::thread::spawn(move || {
            let hub = pr::hub::of(&root);
            let found = pr::source::find(&*hub, &root, &what, unix_now());
            let _ = proxy.send_event(UserEvent::WorkFound(wid, root, found, agent));
        });
        true
    }

    /// The chosen row's worktree with the first agent there is, without
    /// the window.
    fn source_at_once(&mut self) {
        let agent = self.installed_agents().into_iter().next().map(|l| l.id);
        let Some(p) = win!(self).and_then(|w| w.palette.take()) else {
            return;
        };
        let to = p.place_hits().get(p.selected).map(|&i| p.places.as_ref().map(|l| l[i].to.clone()));
        if let Some(Some(sidebar::Click::From(what))) = to {
            self.workspace_from(&format!("{what} {}", agent.as_deref().unwrap_or("none")));
        }
        self.redraw_all();
    }

    fn show_sources(&mut self, wid: WindowId, root: PathBuf) {
        let Some(w) = self.wins.get_mut(&wid) else { return };
        let mut list = palette::Palette::goto(Vec::new());
        list.list = palette::List::Sources;
        w.popup = None;
        w.palette = Some(list);
        self.sources = Some(Sources {
            service: pr::hub::guess(&root),
            wid,
            root: root.clone(),
            branches: Vec::new(),
            online: None,
        });
        self.fill_sources();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let branches = pr::source::branches(&root, unix_now());
            let _ = proxy.send_event(UserEvent::WorkBranches(root.clone(), branches));
            let found = pr::source::online(&*pr::hub::of(&root), unix_now());
            let _ = proxy.send_event(UserEvent::WorkOnline(root, found));
        });
    }

    fn in_list(&self, s: &Sources) -> Vec<pr::source::Item> {
        let online = self.online.get(&s.root).cloned().unwrap_or_default();
        pr::source::together(online, s.branches.clone())
    }

    /// Puts what is known by now into the open list. The chosen row stays
    /// chosen when others come in above it.
    fn fill_sources(&mut self) {
        let Some(s) = &self.sources else { return };
        let list = self.wins.get(&s.wid).and_then(|w| w.palette.as_ref());
        if list.is_none_or(|p| p.list != palette::List::Sources) {
            return;
        }
        let items = self.in_list(s);
        let on = s.service;
        let caption = match &s.online {
            None => format!("New worktree from…   asking {}", on.name()),
            Some(Ok(())) => format!(
                "New worktree from an issue, a {} or a branch   ⌘↵ at once",
                on.request()
            ),
            Some(Err(e)) => format!("New worktree from a branch.   {e}"),
        };
        let Some(w) = self.wins.get_mut(&s.wid) else { return };
        let Some(p) = &mut w.palette else { return };
        let place = |title: String, detail: String, what: String| palette::Place {
            tab: None,
            title,
            detail,
            to: sidebar::Click::From(what),
            icon: None,
        };
        let mut places: Vec<palette::Place> = items
            .iter()
            .map(|i| place(i.title(), i.detail(), i.what()))
            .collect();
        if let Some(what) = pr::source::asks(&p.query) {
            let known = [what.clone(), format!("issue/{what}"), format!("pull/{what}")];
            if !items.iter().any(|i| known.contains(&i.what())) {
                let title = pr::source::written(&what);
                places.push(place(title, format!("look it up on {}", on.name()), what));
            }
        }
        let chosen = match (p.selected, &p.places) {
            (1.., Some(old)) => p.place_hits().get(p.selected).map(|&i| old[i].to.clone()),
            _ => None,
        };
        p.places = Some(places);
        p.caption = Some(caption);
        let hits = p.place_hits();
        p.selected = match (chosen, &p.places) {
            (Some(to), Some(new)) => hits.iter().position(|&i| new[i].to == to),
            _ => None,
        }
        .unwrap_or(p.selected.min(hits.len().saturating_sub(1)));
        w.window.request_redraw();
    }

    /// Shows its checkout, or the New Worktree window filled in for it;
    /// with an agent, makes the worktree right away.
    fn work_on(&mut self, root: &std::path::Path, item: &pr::source::Item, agent: Option<&str>) {
        let work = match pr::source::plan(root, item) {
            pr::source::Plan::Open(path) => return self.show_folder_space(path),
            pr::source::Plan::New(work) => work,
        };
        self.open_space_form();
        let home = dirs::home_dir().unwrap_or_default();
        if let Some(w) = win!(self)
            && let Some(f) = w.space_form.take()
        {
            let f = f.for_work(&spaceform::tilde(root, &home), work);
            w.space_form = Some(match agent {
                Some(a) => f.with_agent(a),
                None => f,
            });
            w.window.request_redraw();
        }
        if agent.is_some() {
            self.create_from_form();
        }
    }

    /// A first message where the new space's agent takes its messages, for
    /// the person to finish and send.
    fn put_draft(&mut self, text: String) {
        let Some(w) = win!(self) else { return };
        let id = w.focused;
        let Some(p) = w.panes.get(&id) else { return };
        if p.launch.command.starts_with(CHAT_COMMAND) {
            p.chat_view.borrow_mut().dock.type_text(&text);
            w.window.request_redraw();
        } else if !p.launch.command.is_empty() {
            self.add_draft(id, &text);
        }
    }

    /// Text to paste into the agent in a terminal once it takes some.
    fn add_draft(&mut self, id: PaneId, text: &str) {
        let now = Instant::now();
        let d = self.drafts.entry(id).or_insert_with(|| Draft {
            text: String::new(),
            look: Some(now),
            until: now + DRAFT_LIFE,
        });
        d.text.push_str(text);
        d.until = now + DRAFT_LIFE;
    }

    /// Pastes first messages into agents that are ready for them; when to
    /// look again.
    fn flush_drafts(&mut self, now: Instant) -> Option<Instant> {
        let due: Vec<PaneId> = self
            .drafts
            .iter()
            .filter(|(_, d)| d.look.is_some_and(|t| t <= now))
            .map(|(id, _)| *id)
            .collect();
        if !due.is_empty() {
            self.refresh_core_infos();
        }
        for id in due {
            let pane = self.wins.values_mut().find_map(|w| w.panes.get_mut(&id));
            let (Some(p), Some(mut d)) = (pane, self.drafts.remove(&id)) else {
                continue;
            };
            let typed = !self.pending_type.contains_key(&id);
            let runs = pane_program(p, &self.core_infos).is_some();
            // Back at the shell's prompt: the agent has quit or isn't there.
            if d.until <= now || typed && !runs && p.term.at_input {
                continue;
            }
            // The shell's own prompt takes pastes too, and a question (does
            // it trust this folder?) would take the text for an answer.
            if typed
                && runs
                && p.term.bracketed_paste
                && agents::find_dialog(&p.term.screen_text()).is_none()
            {
                paste(p, &d.text);
                continue;
            }
            d.look = None;
            self.drafts.insert(id, d);
        }
        self.drafts.values().filter_map(|d| d.look).min()
    }

    fn ask_archive_space(&mut self) {
        let Some(wid) = self.active else { return };
        let Some(w) = self.wins.get(&wid).filter(|w| !w.empty) else {
            return;
        };
        let sid = w.book.current_space();
        let name = w.space_label(sid);
        // A sleeping space has tabs to bring back.
        let empty = !w.asleep() && w.book.tabs_of(sid).iter().all(|t| w.is_ghost(*t));
        let preset = match self.capture_space_preset(&name, true) {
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

    /// Puts the space being looked at to sleep: its tabs are written down
    /// and everything in them ends. It stays in the sidebar.
    fn sleep_space(&mut self, event_loop: &ActiveEventLoop) {
        const TITLE: &str = "Couldn't put the space to sleep";
        self.keep_drafts(Instant::now(), true);
        let Some(wid) = self.active.filter(|w| Some(*w) != self.quick) else {
            return;
        };
        let Some(w) = self.wins.get(&wid).filter(|w| !w.empty) else {
            return;
        };
        let sid = w.book.current_space();
        let name = w.space_label(sid);
        let tabs = w.book.tabs_of(sid);
        if tabs.iter().all(|t| w.is_ghost(*t)) {
            return self.error_toast(TITLE, "Nothing runs in it");
        }
        if !self.confirmed {
            let panes = tabs.iter().flat_map(|t| w.panes_of_tab(*t));
            let panes = panes.filter_map(|p| w.panes.get(&p));
            let busy: Vec<String> = panes.filter_map(what_sleep_ends).collect();
            if !busy.is_empty() {
                let proxy = self.proxy.clone();
                os::confirm_sheet(
                    &w.window,
                    &format!("Put {name} to sleep?"),
                    &format!(
                        "{}.\n\nAgents go on with their conversations when you wake it, \
                         other programs have to be started again.",
                        busy.join(", ")
                    ),
                    "Put to Sleep",
                    move || {
                        let action = Action::ToggleSpaceSleep;
                        let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action));
                    },
                );
                return;
            }
        }
        let record = self
            .capture_space_preset(&name, true)
            .and_then(|preset| archive::save_in(&archive::sleeping(), &preset, false));
        let record = match record {
            Ok(r) => r,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        for t in tabs {
            self.close_tab(event_loop, wid, t, false, true);
        }
        if let Some(space) = win!(self).and_then(|w| w.book.space_mut(sid)) {
            space.asleep = Some(record.id);
        }
        self.sync_projects(true);
        self.redraw_all();
    }

    /// Opens the tabs of the sleeping space being looked at again.
    fn wake_space(&mut self) {
        let Some(w) = win_ref!(self) else { return };
        let sid = w.book.current_space();
        let Some(id) = w.book.space(sid).and_then(|s| s.asleep.clone()) else {
            return;
        };
        let folder = archive::sleeping();
        let record = match archive::find_in(&folder, &id) {
            Ok(r) => r,
            Err(e) => {
                // Nothing to wake it with: an ordinary space without
                // terminals from here on.
                if let Some(s) = win!(self).and_then(|w| w.book.space_mut(sid)) {
                    s.asleep = None;
                }
                return self.error_toast("Its tabs can't be opened again", &e);
            }
        };
        if !self.open_tabs_from(&record.preset, None, Some(sid)) {
            return;
        }
        if let Some(w) = win!(self) {
            w.drop_ghosts(sid);
            if let Some(s) = w.book.space_mut(sid) {
                s.asleep = None;
                s.collapsed = false;
            }
        }
        self.sync_projects(true);
        if let Err(e) = archive::remove_in(&folder, &id) {
            eprintln!("ring: {e}");
        }
        self.redraw_all();
    }

    /// Closing a sleeping space forgets its tabs: asks. False: it doesn't
    /// sleep.
    fn ask_close_asleep(&self) -> bool {
        let (Some(wid), Some(w)) = (self.active, win_ref!(self)) else {
            return false;
        };
        if !w.asleep() {
            return false;
        }
        let name = w.space_label(w.book.current_space());
        let proxy = self.proxy.clone();
        os::confirm_sheet(
            &w.window,
            &format!("Close {name}?"),
            "It is asleep: its tabs are forgotten. The folder and the agents' conversations stay.",
            "Close Space",
            move || {
                let _ = proxy.send_event(UserEvent::ConfirmClose(wid, Action::CloseSpace));
            },
        );
        true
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

/// What putting a pane to sleep cuts off: an agent at work, a program.
fn what_sleep_ends(p: &Pane) -> Option<String> {
    let works = |name: &str| Some(format!("{} is working", agents::display_name(name)));
    let status = p.status.as_ref();
    let busy = status.filter(|s| ["working", "blocked"].contains(&s.state.as_str()));
    if let Some(c) = &p.term.chat {
        // Tasks and waiting messages outlive a turn.
        let busy = busy.is_some() || !c.tasks.is_empty() || !c.queue.is_empty();
        if busy {
            return works(&c.agent);
        }
        // A draft is kept with the session: a chat nothing was sent in yet
        // has none.
        let name = agents::display_name(&c.agent);
        let unsent = c.session.is_empty() && p.chat_view.borrow().dock.unsent();
        return unsent.then(|| format!("a message to {name} isn't sent"));
    }
    if let Some(s) = busy {
        return works(&s.app);
    }
    let program = p.pty.running_program()?;
    (!agents::is_agent(&program)).then(|| format!("{program} is running"))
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
            picker.caption = Some(view.label().into());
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
            (space.muted, space.pinned),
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
        let from = self.wins.get_mut(&here);
        let asleep = from.and_then(|w| w.book.space_mut(sid)?.asleep.take());
        if let Some(space) = self
            .wins
            .get_mut(&target)
            .and_then(|t| t.book.space_mut(target_sid))
        {
            let (name, dir, machine, preset, collapsed, (muted, pinned), env) = props;
            space.name = name;
            space.dir = dir;
            space.machine = machine;
            space.preset = preset;
            space.collapsed = collapsed;
            (space.muted, space.pinned) = (muted, pinned);
            space.env = env;
            space.asleep = asleep;
        }
        if let Some(t) = self.wins.get_mut(&target) {
            t.book.arrange();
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
