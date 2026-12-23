// A chat at its plan's usage limit: the person may let another account or
// agent go on. The session itself can't move (another account can't open
// it), so a new chat in the same folder gets the end of the conversation as
// text, like Hand Off. It is always the person's click.

/// How long the list of who could go on is taken as it is.
const OTHERS_AGAIN: Duration = Duration::from_secs(5);

/// Somebody else goes on for the chat in `pane`.
#[derive(Debug)]
struct WentOn {
    pane: PaneId,
    /// Its name.
    with: String,
    started: Result<String, String>,
    window: Option<WindowId>,
    dir: PathBuf,
    /// The queued messages that went along.
    queue: Vec<String>,
    /// The chat would have gone on by itself at the reset.
    auto: bool,
}

impl App {
    /// Chats in view that wait at a limit learn who could go on instead:
    /// their row offers it only then.
    fn glance_at_limits(&mut self, now: Instant) {
        let waits = |w: &Win, id: &PaneId| {
            let chat = w.panes.get(id).and_then(|p| p.term.chat.as_ref());
            chat.is_some_and(|c| c.limit.hit && c.limit.with.is_empty())
        };
        let mut found = Vec::new();
        for (wid, w) in self.wins.iter().filter(|(_, w)| !w.occluded && !w.retired) {
            let panes = w.rects().into_iter().map(|(id, _)| id);
            found.extend(panes.filter(|id| waits(w, id)).map(|id| (*wid, id)));
        }
        if found.is_empty() {
            self.others_at.clear();
            return;
        }
        self.others_at.retain(|id, _| found.iter().any(|(_, f)| f == id));
        for (wid, id) in found {
            if self.others_at.get(&id).is_some_and(|t| now < *t + OTHERS_AGAIN) {
                continue;
            }
            self.others_at.insert(id, now);
            let names: Vec<String> = self.who_goes_on(id).into_iter().map(|(l, _)| l.name).collect();
            let Some(w) = self.wins.get(&wid) else { continue };
            let Some(p) = w.panes.get(&id) else { continue };
            let dock = &mut p.chat_view.borrow_mut().dock;
            if dock.others != names {
                dock.others = names;
                w.window.request_redraw();
            }
        }
    }

    fn chat_of(&self, pane: PaneId) -> Option<&Chat> {
        let p = self.wins.values().find_map(|w| w.panes.get(&pane))?;
        p.term.chat.as_deref()
    }

    fn who_goes_on(&self, pane: PaneId) -> Vec<(profiles::Listed, bool)> {
        let Some(c) = self.chat_of(pane) else {
            return Vec::new();
        };
        let id = if c.profile.is_empty() { &c.agent } else { &c.profile };
        profiles::instead_of(id, &profiles::load().0, self.installed_agents())
    }

    /// The menu of "Go On With…".
    fn pick_who_goes_on(&mut self, pane: PaneId) {
        let others = self.who_goes_on(pane);
        if others.is_empty() {
            let why = "Add another account as an agent profile (agents.toml)";
            return self.error_toast("Nobody else can go on", why);
        }
        let mut entries = vec![popup::Entry::heading("Go On With")];
        for (l, same) in others {
            let mut e = popup::Entry::item(l.name, Action::GoOnWith(pane, l.id));
            e.icon = icons::find(&l.agent);
            if same {
                e.detail = "likely the same limit".into();
            }
            entries.push(e);
        }
        entries.push(popup::Entry::separator());
        entries.push(popup::Entry::hint("Gets the end of this chat as text"));
        self.place_popup(entries, true, None);
    }

    /// `to` goes on with the work of the chat in `pane`, in a tab beside it.
    fn go_on_with(&mut self, pane: PaneId, to: &str) {
        const TITLE: &str = "Couldn't go on";
        let found = self.wins.values().find_map(|w| w.panes.get(&pane));
        let Some((p, c)) = found.and_then(|p| Some((p, p.term.chat.as_ref()?))) else {
            return;
        };
        // It went on meanwhile, or somebody else does already.
        if !c.limit.hit || !c.limit.with.is_empty() {
            return;
        }
        let dir = PathBuf::from(&c.cwd);
        // A picture stays: it can't go along in a first message.
        let gone = c.queue.iter().filter(|q| q.images.is_empty());
        let (queue, waiting): (Vec<_>, Vec<_>) = gone.map(|q| (q.id.clone(), q.text.clone())).unzip();
        let text = p.term.recent_text(2000);
        let text = agenttask::transcript_tail(&text, agenttask::TRANSCRIPT_BUDGET);
        let task = agenttask::limit_prompt(&c.name, &dir, &text, &waiting);
        let auto = c.limit.auto;
        let env = p.launch.env.clone();
        let started = self.limit_run(to, task, &dir, env);
        let (with, run, client) = match started {
            Ok(s) => s,
            Err(e) => return self.error_toast(TITLE, &e),
        };
        // Not both, should it reset right now.
        self.chat_send(pane, &ChatInput::AfterLimit { auto: false });
        let (proxy, window) = (self.proxy.clone(), self.active);
        std::thread::spawn(move || {
            let made = client.call(daemon::proto::Op::Run(run));
            let id = made.map_err(|e| e.message).and_then(|v| {
                let id = v["id"].as_str().map(String::from);
                id.ok_or_else(|| "the core started nothing".to_string())
            });
            let _ = proxy.send_event(UserEvent::WentOn(Box::new(WentOn {
                pane,
                with,
                started: id,
                window,
                dir,
                queue,
                auto,
            })));
        });
    }

    /// Its name and how it starts: as a chat the way the person likes it,
    /// else in its terminal.
    #[allow(clippy::type_complexity)]
    fn limit_run(
        &mut self,
        to: &str,
        task: String,
        dir: &std::path::Path,
        env: std::collections::BTreeMap<String, String>,
    ) -> Result<(String, daemon::proto::Run, Arc<daemon::Client>), String> {
        let profile = profiles::resolve(to)?;
        let chat = self.opens_as_chat(to);
        let mut spec = match chat {
            true => self.chat_spec(vec![to.to_string()], dir.to_path_buf()),
            false => {
                let own = profiles::load().0.iter().any(|p| p.id == to);
                let argv = match own {
                    true => profiles::exec_words(to),
                    false => vec![to.to_string()],
                };
                daemon::server::default_spec(&self.user, &argv, dir.to_path_buf())
            }
        };
        // The space's own.
        spec.env.retain(|(key, _)| !env.contains_key(key));
        spec.env.extend(env);
        let run = daemon::proto::Run {
            argv: spec.argv.clone(),
            spec: Some(spec),
            task: Some(task),
            // A chat says when it is up.
            ready_quiet: !chat,
            cwd: Some(dir.to_string_lossy().into_owned()),
            name: Some(profile.name.clone()),
            window: true,
            notify: false,
            answer_now: true,
            ..Default::default()
        };
        Ok((profile.name, run, self.core_client()?))
    }

    /// The new one runs: only now the old chat is told, else it waits on
    /// as before.
    fn went_on(&mut self, w: WentOn) {
        let id = match w.started {
            Ok(id) => id,
            Err(e) => {
                self.chat_send(w.pane, &ChatInput::AfterLimit { auto: w.auto });
                return self.error_toast("Couldn't go on", &e);
            }
        };
        self.chat_send(
            w.pane,
            &ChatInput::WentOn {
                with: w.with,
                queue: w.queue,
            },
        );
        self.template_started(Ok(id), w.window, w.dir, false);
    }
}
