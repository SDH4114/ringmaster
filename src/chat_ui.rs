// Chats with agents in panes (`chat/`): starting them, keys, the mouse, the
// clipboard and answers. Included by main.rs.

use chat::dock::{Mods as ChatMods, Press};
use chat::model::{Chat, Input as ChatInput};
use chat::view::{Effect, View as ChatView};

/// How presets and archives name a chat; its arguments follow.
const CHAT_COMMAND: &str = "ring chat ";

/// A pull request whose checks somebody waits for.
struct PullWatch {
    /// The chat that opened it or pushed to it, and its folder.
    pane: PaneId,
    root: PathBuf,
    pull: chat::pulls::Pull,
    until: Instant,
}

/// Checks that hang aren't waited for forever.
const PULLS_WATCHED: Duration = Duration::from_secs(6 * 3600);

/// Pasted pictures are kept this long (a chat may be continued).
const PASTED_KEEP: Duration = Duration::from_secs(14 * 24 * 3600);

/// `ring chat`'s arguments from how a session file or preset keeps them.
fn chat_words(args: &str) -> Vec<String> {
    args.split_whitespace().map(String::from).collect()
}

/// The command that opens an agent's own interface with a session. `id`:
/// the agent, or a profile of it (`profiles::shell_line` starts that).
fn terminal_command(id: &str, agent: &str, session: &str) -> String {
    let flag = match agent {
        _ if session.is_empty() => return id.to_string(),
        "claude" => "--resume",
        "codex" => "resume",
        "opencode" => "--session",
        "agy" => "--conversation",
        _ => return id.to_string(),
    };
    format!("{id} {flag} {}", shell_quote(session))
}

/// Whether a link may open outside Ringmaster: pages and mail only (an
/// agent wrote it).
fn opens_outside(link: &str) -> bool {
    let low = link.to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|s| low.starts_with(s))
}

fn open_outside(link: &str) {
    if let Err(e) = os::open_command().arg(link).spawn() {
        eprintln!("ring: open {link}: {e}");
    }
}

/// "src/a.rs:12:3" or "src/a.rs#L12" -> the path and the line.
fn split_place(text: &str) -> (String, Option<usize>) {
    if let Some((path, rest)) = text.rsplit_once("#L") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return (path.to_string(), digits.parse().ok());
    }
    let mut path = text;
    let mut line = None;
    for _ in 0..2 {
        if let Some((head, n)) = path.rsplit_once(':')
            && !head.is_empty()
            && let Ok(n) = n.parse::<usize>()
        {
            path = head;
            line = Some(n);
        } else {
            break;
        }
    }
    (path.to_string(), line)
}

/// A key as the chat needs it: what it is with the layout, by its place on
/// a US keyboard, and the text it types.
struct ChatKey<'a> {
    key: &'a Key,
    /// The character without modifiers.
    plain: Key,
    physical: Option<char>,
    text: Option<&'a str>,
}

/// A key for the chat, or None for the window (shortcuts it keeps).
/// `mac`: ⌘ and ⌥ edit text; elsewhere Ctrl does.
fn chat_press(k: &ChatKey, m: &mut ChatMods, mac: bool) -> Option<Press> {
    use winit::keyboard::NamedKey as N;
    let named = match k.key {
        Key::Named(N::Tab) if m.ctrl || m.cmd => return None,
        Key::Named(n) => match n {
            N::Enter => Some(Press::Enter),
            N::Escape => Some(Press::Esc),
            N::Tab => Some(Press::Tab),
            N::ArrowUp => Some(Press::Up),
            N::ArrowDown => Some(Press::Down),
            N::ArrowLeft => Some(Press::Left),
            N::ArrowRight => Some(Press::Right),
            N::Home => Some(Press::Home),
            N::End => Some(Press::End),
            N::Backspace => Some(Press::Back),
            N::Delete => Some(Press::Delete),
            _ => None,
        },
        _ => None,
    };
    if let Some(p) = named {
        if !mac && m.ctrl && !m.alt && !m.shift {
            match p {
                Press::Left | Press::Right | Press::Back | Press::Delete => {
                    (m.ctrl, m.alt) = (false, true);
                }
                Press::Enter => (m.ctrl, m.cmd) = (false, true),
                _ => {}
            }
        }
        // Splits and zoom: ⌥⌘ or ⌃⌘ with arrows, ⇧⌘Enter.
        let window = m.cmd && (m.alt || m.ctrl) || m.ctrl && m.shift;
        let zoom = m.cmd && m.shift && p == Press::Enter;
        return (!window && !zoom).then_some(p);
    }
    if m.cmd || m.ctrl {
        let c = match &k.plain {
            Key::Character(c) if c.is_ascii() => c.to_lowercase(),
            _ => k.physical?.to_string(),
        };
        if m.alt || m.shift && c != "z" || m.cmd && m.ctrl {
            return None;
        }
        if !mac && m.ctrl && ["a", "c", "v", "x", "z"].contains(&c.as_str()) {
            (m.ctrl, m.cmd) = (false, true);
        }
        return Some(Press::Text(c));
    }
    let t = k.text?;
    (!t.is_empty() && !t.chars().any(char::is_control)).then(|| Press::Text(t.to_string()))
}

impl Pane {
    /// Whether the composer changed, and when to look again (ms).
    fn keep_draft(&mut self, hurry: bool) -> (bool, Option<u64>) {
        let Some(chat) = self.term.chat.as_ref().filter(|_| !self.read_only) else {
            return (false, None);
        };
        let now = chat::host::now_ms();
        let keep = self.chat_view.borrow_mut().dock.keep(chat, now, hurry);
        if let Some(draft) = keep.tell {
            if let Err(e) = chat::drafts::save(&session::state_dir(), &chat.session, &draft) {
                eprintln!("ring: keeping a draft: {e}");
            }
            self.pty
                .write(&chat::wire::encode(&ChatInput::Draft { draft }));
        }
        (keep.changed, keep.again)
    }
}

impl App {
    /// The focused pane, when it shows a chat.
    fn chat_focused(&self) -> Option<PaneId> {
        let w = win_ref!(self)?;
        let p = w.panes.get(&w.focused)?;
        p.term.chat.is_some().then_some(w.focused)
    }

    /// The pane under the mouse, when it shows a chat (and nothing of the
    /// interface is over it).
    fn chat_under_mouse(&self) -> Option<PaneId> {
        let w = win_ref!(self)?;
        let (id, _) = w.pane_at(self.mouse.x, self.mouse.y)?;
        w.panes.get(&id)?.term.chat.is_some().then_some(id)
    }

    /// Runs `f` on a pane's chat and its view, and draws the window again.
    fn with_chat<T>(&mut self, id: PaneId, f: impl FnOnce(&mut ChatView, &Chat) -> T) -> Option<T> {
        let w = win!(self)?;
        let p = w.panes.get(&id)?;
        let chat = p.term.chat.as_ref()?;
        let out = f(&mut p.chat_view.borrow_mut(), chat);
        w.window.request_redraw();
        Some(out)
    }

    /// Keys while the focused pane shows a chat. True if used.
    fn chat_key(&mut self, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey as N;
        let Some(id) = self.chat_focused() else {
            return false;
        };
        let Some(p) = win_ref!(self).and_then(|w| w.panes.get(&id)) else {
            return false;
        };
        if p.search.is_some() || p.read_only || is_modifier_key(&event.logical_key) {
            return false;
        }
        let mut m = ChatMods {
            cmd: self.modifiers.super_key(),
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            ctrl: self.modifiers.control_key(),
        };
        if let Key::Named(k @ (N::PageUp | N::PageDown)) = &event.logical_key
            && !m.cmd
            && !m.ctrl
        {
            let up = *k == N::PageUp;
            self.with_chat(id, |v, _| v.page(up));
            return true;
        }
        let key = ChatKey {
            key: &event.logical_key,
            plain: event.key_without_modifiers(),
            physical: input::physical_char(event.physical_key),
            text: event.text.as_deref(),
        };
        let Some(press) = chat_press(&key, &mut m, cfg!(target_os = "macos")) else {
            return false;
        };
        let ctrl = self.modifiers.control_key();
        if self.with_chat(id, |v, _| v.larger_key(&press)) == Some(true) {
            return true;
        }
        let effects = self.with_chat(id, |v, c| {
            let text = matches!(&press, Press::Text(_));
            // With nothing written these are the transcript's.
            if m.cmd && v.dock.field.is_empty() {
                match &press {
                    Press::Up => {
                        v.go_to_start();
                        return Some(Vec::new());
                    }
                    Press::Down => {
                        v.go_to_end();
                        return Some(Vec::new());
                    }
                    Press::Text(t) if t == "a" => {
                        v.select_all();
                        return Some(Vec::new());
                    }
                    _ => {}
                }
            }
            if m.cmd && matches!(&press, Press::Text(t) if t == "c") {
                if let Some(t) = v.selected() {
                    return Some(vec![Effect::Copy(t)]);
                }
                // Ctrl+C with nothing to copy interrupts, as in a terminal.
                if ctrl && v.dock.field.selected().is_empty() {
                    (m.ctrl, m.cmd) = (true, false);
                }
            }
            if !m.cmd || !text {
                v.unselect();
            }
            v.dock.key(press, m, c)
        });
        let Some(Some(effects)) = effects else {
            return false;
        };
        self.chat_effects(id, effects);
        if self.user.config.mouse_hide_while_typing
            && let Some(w) = win_ref!(self)
        {
            w.window.set_cursor_visible(false);
        }
        true
    }

    /// Actions that mean something else in a chat than in a terminal.
    /// None: the usual thing.
    fn chat_action(&mut self, action: &Action) -> Option<bool> {
        let id = self.chat_focused()?;
        match action {
            Action::CopyToClipboard => {
                let text = self.with_chat(id, |v, _| {
                    v.selected().or_else(|| {
                        let t = v.dock.field.selected();
                        (!t.is_empty()).then(|| t.to_string())
                    })
                })?;
                if let Some(t) = &text {
                    pbcopy(t);
                }
                return Some(text.is_some());
            }
            Action::PasteFromClipboard => self.chat_paste(id),
            Action::PasteFromSelection => {
                let text = self.selection_clip.clone()?;
                self.with_chat(id, |v, _| v.dock.type_text(&text))?;
            }
            Action::SelectAll => self.with_chat(id, |v, _| {
                if v.dock.field.is_empty() {
                    v.select_all();
                } else {
                    v.dock.field.select_all();
                }
            })?,
            Action::ScrollToTop => self.with_chat(id, |v, _| v.go_to_start())?,
            Action::ScrollToBottom => self.with_chat(id, |v, _| v.go_to_end())?,
            Action::ScrollPageUp => self.with_chat(id, |v, _| v.page(true))?,
            Action::ScrollPageDown => self.with_chat(id, |v, _| v.page(false))?,
            Action::ScrollPageLines(n) => {
                let line = win_ref!(self)?.renderer.ui_h as f32;
                self.with_chat(id, |v, _| v.wheel(-(*n as f32) * line))?;
            }
            Action::ScrollPageFractional(f) => self.with_chat(id, |v, _| v.pages(*f))?,
            Action::JumpToPrompt(n) => self.with_chat(id, |v, c| v.jump_message(*n, c))?,
            Action::CopyLastOutput => {
                let said = self.with_chat(id, |_, c| c.last_text().map(String::from))?;
                match said {
                    Some(t) => {
                        pbcopy(&t);
                        self.push_toast("Copied the last answer".into(), String::new(), "idle", None);
                    }
                    None => return Some(false),
                }
            }
            Action::SearchSelection => {
                let text = self.with_chat(id, |v, _| v.selected())?;
                let query = text.as_deref().and_then(|t| t.lines().next());
                let query = query.unwrap_or_default().trim().to_string();
                if query.is_empty() {
                    return Some(false);
                }
                let w = win!(self)?;
                let p = w.panes.get_mut(&id)?;
                p.search = Some(Search::new(query));
            }
            // The grid under the chat isn't what the person sees.
            Action::ClearScreen
            | Action::Reset
            | Action::CopyMode
            | Action::ScrollToSelection
            | Action::ScrollToRow(_)
            | Action::AdjustSelection(_) => {}
            _ => return None,
        }
        Some(true)
    }

    fn chat_effects(&mut self, id: PaneId, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Send(i) => self.chat_send(id, &i),
                Effect::Copy(t) => pbcopy(&t),
                Effect::Link(l) if opens_outside(&l) => open_outside(&l),
                Effect::Link(l) | Effect::File(l) => self.chat_file(id, &l),
                Effect::Review { file, turn } => {
                    let Some(cwd) = self.with_chat(id, |_, c| PathBuf::from(&c.cwd)) else {
                        continue;
                    };
                    let file = cwd.join(file);
                    let (option, root) = match turn {
                        // Its snapshots are those of the chat's folder,
                        // with Git or without.
                        Some(t) => {
                            let root = worktree::toplevel(&cwd).unwrap_or(cwd);
                            (format!("{} {t}", review::TURN), Ok(root))
                        }
                        None => (String::new(), self.git_root(Some(&file))),
                    };
                    let shown = root.and_then(|r| self.review(&option, Some(&file), r, false));
                    if let Err(e) = shown {
                        self.error_toast("Review", &e);
                    }
                }
                Effect::Pull(url) => {
                    let cwd = self.with_chat(id, |_, c| PathBuf::from(&c.cwd));
                    let pull = chat::pulls::Pull::Opened(url.clone());
                    let home = pr::local::home(&cwd.unwrap_or_default(), &pull);
                    let root = worktree::toplevel(&home);
                    match root {
                        Ok(root) => self.open_pull(&url, root),
                        Err(e) => self.error_toast("Pull request", &e),
                    }
                }
                Effect::Fix(url) => {
                    let Some(cwd) = self.with_chat(id, |_, c| PathBuf::from(&c.cwd)) else {
                        continue;
                    };
                    let tx = self.proxy.clone();
                    std::thread::spawn(move || {
                        let found = pr::repair(&*pr::hub::about(&cwd, Some(&url)), &url);
                        let _ = tx.send_event(UserEvent::PullRepair(id, found));
                    });
                }
                Effect::Open { args, beside } => {
                    let Some(cwd) = self.with_chat(id, |_, c| PathBuf::from(&c.cwd)) else {
                        continue;
                    };
                    self.open_chat(args, cwd, beside);
                }
                Effect::GoOnWith => self.pick_who_goes_on(id),
                Effect::Tell(why) => self.push_toast(why.into(), String::new(), "idle", None),
                Effect::Paste => self.chat_paste(id),
                Effect::Dictate => {
                    self.toggle_dictation();
                }
                Effect::DictationMenu => self.dictation_menu(),
                Effect::PickImage => {
                    let Some(w) = win_ref!(self) else { continue };
                    let cwd = w.panes.get(&id).and_then(|p| p.term.chat.as_ref());
                    let start = cwd.map(|c| PathBuf::from(&c.cwd)).unwrap_or_default();
                    let proxy = self.proxy.clone();
                    os::choose_file(&w.window, &start, "File for the agent", move |path| {
                        let _ = proxy.send_event(UserEvent::ChatFile(id, path));
                    });
                }
            }
        }
    }

    // ---- the pull requests of a chat ----

    /// What keeps a pull request from being merged was read: it goes beside
    /// the next message, which the person sends.
    fn on_pull_repair(&mut self, id: PaneId, found: Result<(String, String), String>) {
        let pane = self.wins.values().find_map(|w| w.panes.get(&id));
        let Some(p) = pane else { return };
        p.chat_view.borrow_mut().reading.clear();
        let (name, text) = match found {
            Ok(f) => f,
            Err(e) => {
                self.redraw_all();
                return self.error_toast("Pull request", &e);
            }
        };
        let dock = &mut p.chat_view.borrow_mut().dock;
        if dock.field.is_empty() {
            dock.type_text(&format!("Repair {}.", name.to_lowercase()));
        }
        dock.add_piece(&name, &text);
        self.redraw_all();
    }

    /// The folder of the chat in this pane, if its pull requests are asked
    /// about: it is on this computer, and the person hasn't said no.
    fn pulls_root(&self, w: &Win, id: PaneId) -> Option<PathBuf> {
        let chat = w.panes.get(&id)?.term.chat.as_ref()?;
        let tab = w.tab_of_pane(id).and_then(|t| w.book.tab(t));
        let space = tab.and_then(|t| w.book.space(t.space));
        let local = space.is_none_or(|s| s.machine.is_none());
        (local && self.user.config.pull_request_status).then(|| PathBuf::from(&chat.cwd))
    }

    /// A turn is over: the checks of what it opened or pushed start now.
    fn watch_pulls(&mut self, id: PaneId) {
        let Some(w) = self.wins.values().find(|w| w.panes.contains_key(&id)) else {
            return;
        };
        let Some(root) = self.pulls_root(w, id) else {
            return;
        };
        let chat = w.panes.get(&id).and_then(|p| p.term.chat.as_ref());
        let pulls = chat.map(|c| chat::pulls::of(c.last_turn()));
        for pull in pulls.unwrap_or_default() {
            pr::brief::touched(&root, &pull);
            self.watches.retain(|w| w.pull != pull || w.root != root);
            self.watches.push(PullWatch {
                pane: id,
                root: root.clone(),
                pull,
                until: Instant::now() + PULLS_WATCHED,
            });
        }
    }

    /// Asks about the pull requests in the chats that are shown, and about
    /// those whose checks run; when to look next.
    fn glance_at_pulls(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut ask = |root: &std::path::Path, pull: &chat::pulls::Pull| {
            let tx = self.proxy.clone();
            let (found, again) = pr::brief::about(root, pull, move || {
                let _ = tx.send_event(UserEvent::PullRequest);
            });
            next = next.into_iter().chain(again).min();
            (found, again)
        };
        let seen = |w: &&Win| !w.occluded && !w.retired && w.closed_until.is_none();
        for w in self.wins.values().filter(seen) {
            for (id, _) in w.rects() {
                let Some(p) = w.panes.get(&id) else { continue };
                let asks = p.chat_view.borrow().asks.clone();
                if asks.is_empty() {
                    continue;
                }
                let Some(root) = self.pulls_root(w, id) else {
                    continue;
                };
                let known = &mut p.chat_view.borrow_mut().pulls;
                for pull in asks {
                    let (found, _) = ask(&root, &pull);
                    if known.get(&pull).cloned().unwrap_or_default() != found {
                        known.insert(pull, found);
                        w.window.request_redraw();
                    }
                }
            }
        }
        let mut over = Vec::new();
        let on = self.user.config.pull_request_status;
        self.watches.retain(|w| {
            if !on || now >= w.until {
                return false;
            }
            let (found, again) = ask(&w.root, &w.pull);
            if let (None, pr::brief::Found::Pr(b)) = (again, found) {
                over.push((w.pane, b));
            }
            again.is_some()
        });
        for (pane, b) in over.iter().filter(|(_, b)| b.over > 0) {
            self.checks_over(*pane, b);
        }
        next
    }

    /// The checks of a chat's pull request are over: told like the news of
    /// its agent, unless the person looks at it.
    fn checks_over(&mut self, id: PaneId, b: &pr::brief::Brief) {
        let found = self.wins.iter().find(|(_, w)| w.panes.contains_key(&id));
        let Some((wid, w)) = found.map(|(i, w)| (*i, w)) else {
            return;
        };
        let tab = w.tab_of_pane(id).and_then(|t| w.book.tab(t));
        let space = tab.map(|t| t.space);
        let muted = space.and_then(|s| w.book.space(s)).is_some_and(|s| s.muted);
        let place = space.map(|s| w.space_label(s)).unwrap_or_default();
        let looking = w.has_focus && w.focused == id;
        let cfg = &self.user.config;
        let (wanted, title, state, sound) = match b.failed {
            0 => (cfg.notify_finished, "Checks passed", "done", &cfg.sound_done),
            _ => (cfg.notify_needs_you, "Checks failed", "error", &cfg.sound_blocked),
        };
        if looking || muted || !wanted {
            return;
        }
        sound::play(sound);
        let mut body = format!("{} {}", b.name(), b.title);
        if b.failed > 0 {
            body += &format!(": {} failed", b.failed);
        }
        let in_front = self.wins.values().any(|w| w.has_focus);
        let posted = cfg.desktop_notifications
            && os::post(&os::Notice {
                title,
                subtitle: &place,
                body: &body,
                target: Some(&id.to_string()),
                choices: false,
                always: false,
                picture: None,
            });
        if !in_front {
            w.window
                .request_user_attention(Some(UserAttentionType::Informational));
        } else if !posted && cfg.agent_toasts {
            self.push_toast(title.into(), body, state, Some((wid, id)));
        }
    }

    /// To the program that runs the agent (`chat/host.rs`).
    fn chat_send(&mut self, id: PaneId, i: &ChatInput) {
        let pane = self.wins.values_mut().find_map(|w| w.panes.get_mut(&id));
        let Some(p) = pane.filter(|p| !p.read_only) else {
            return;
        };
        p.pty.write(&chat::wire::encode(i));
        if matches!(i, ChatInput::Send { .. } | ChatInput::Rewrite { .. }) {
            p.chat_view.borrow_mut().go_to_end();
            // What was sent must not come back as a draft.
            p.keep_draft(true);
        }
    }

    /// The composers of all chats, for their hosts (`Dock::keep`). When to
    /// look again.
    fn keep_drafts(&mut self, now: Instant, hurry: bool) -> Option<Instant> {
        let mut wake: Option<u64> = None;
        for w in self.wins.values_mut() {
            for p in w.panes.values_mut() {
                let (changed, again) = p.keep_draft(hurry);
                if changed {
                    w.window.request_redraw();
                }
                wake = [wake, again].into_iter().flatten().min();
            }
        }
        let ms = wake?.saturating_sub(chat::host::now_ms());
        Some(now + Duration::from_millis(ms))
    }

    /// A file the agent named, in Ringmaster's editor or viewer.
    fn chat_file(&mut self, id: PaneId, place: &str) {
        let Some(cwd) = self.with_chat(id, |_, c| PathBuf::from(&c.cwd)) else {
            return;
        };
        let (path, line) = split_place(place.strip_prefix("file://").unwrap_or(place));
        let home = dirs::home_dir().unwrap_or_default();
        let full = match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => cwd.join(&path),
        };
        if full.is_dir() {
            // An app is a folder too: a link doesn't start one.
            let folder = if full.extension().is_some() { full.parent() } else { None };
            open_path(folder.unwrap_or(&full), false);
        } else if full.is_file() {
            self.open_editor_at(&full.to_string_lossy(), line);
        } else {
            self.error_toast("No such file", &path);
        }
    }

    /// The clipboard into the composer: files (copied in Finder), text, or
    /// a picture (a screenshot).
    fn chat_paste(&mut self, id: PaneId) {
        let files = os::clipboard_files();
        if !files.is_empty() {
            for f in files {
                self.chat_attach(id, &f);
            }
            return;
        }
        if let Some(text) = pbpaste() {
            self.with_chat(id, |v, _| v.dock.paste(&text));
            return;
        }
        let Some(png) = os::clipboard_picture() else {
            return;
        };
        match keep_picture(&png) {
            Ok(path) => self.chat_attach(id, &path),
            Err(e) => self.error_toast("Couldn't paste the picture", &e.to_string()),
        }
    }

    /// A file for the next message: a picture is attached, another file
    /// mentioned.
    fn chat_attach(&mut self, id: PaneId, path: &std::path::Path) {
        let path = path.to_string_lossy().into_owned();
        self.with_chat(id, |v, c| v.dock.add_file(&path, c));
    }

    // ---- the mouse ----

    fn chat_mouse_press(&mut self, id: PaneId) {
        let now = Instant::now();
        let (x, y) = (self.mouse.x, self.mouse.y);
        let cell = ((y / 4.0) as usize, (x / 4.0) as usize);
        let count = match self.last_click {
            Some(c)
                if c.pane == id
                    && c.cell.0.abs_diff(cell.0) <= 1
                    && c.cell.1.abs_diff(cell.1) <= 1
                    && now - c.at < multi_click() =>
            {
                c.count % 3 + 1
            }
            _ => 1,
        };
        self.last_click = Some(Click {
            at: now,
            pane: id,
            cell,
            count,
        });
        let shift = self.modifiers.shift_key();
        self.chat_drag = Some(id);
        if let Some(e) = self.with_chat(id, |v, c| v.press(x, y, count, shift, c)) {
            self.chat_effects(id, e);
        }
    }

    fn chat_mouse_release(&mut self, id: PaneId) {
        let done = self.with_chat(id, |v, c| {
            let effects = v.release(chat::host::now_ms(), c);
            (effects, v.selected())
        });
        let Some((effects, selected)) = done else {
            return;
        };
        if let Some(t) = selected {
            if self.user.config.copy_on_select {
                pbcopy(&t);
            }
            self.selection_clip = Some(t);
        }
        self.chat_effects(id, effects);
    }

    /// The mouse moved: a drag in a chat, or the cursor and highlights over
    /// one. True if it was the chat's.
    fn chat_mouse_move(&mut self) -> bool {
        let (x, y) = (self.mouse.x, self.mouse.y);
        if let Some(id) = self.chat_drag {
            self.with_chat(id, |v, _| v.drag(x, y));
            return true;
        }
        let over = if self.drag.is_none() && self.mouse_held.is_none() {
            self.chat_under_mouse()
        } else {
            None
        };
        let Some(id) = over else {
            if self.chat_cursor.take().is_some()
                && let Some(w) = win_ref!(self)
            {
                w.window.set_cursor(CursorIcon::Text);
                w.window.request_redraw();
            }
            return false;
        };
        let Some(w) = win_ref!(self) else {
            return true;
        };
        let Some(p) = w.panes.get(&id) else {
            return true;
        };
        let view = p.chat_view.borrow();
        let icon = match view.clickable(x, y) {
            Some(true) => CursorIcon::Pointer,
            Some(false) => CursorIcon::Default,
            None => CursorIcon::Text,
        };
        let now = (icon, view.hot(x, y));
        if self.chat_cursor != Some(now) {
            if self.chat_cursor.map(|c| c.0) != Some(icon) {
                w.window.set_cursor(icon);
            }
            w.window.request_redraw();
            drop(view);
            self.chat_cursor = Some(now);
        }
        true
    }

    fn chat_wheel(&mut self, id: PaneId, delta: MouseScrollDelta) {
        let speed = self.user.config.mouse_scroll_multiplier.clamp(0.01, 100.0);
        let (x, y) = (self.mouse.x, self.mouse.y);
        let Some(w) = win_ref!(self) else { return };
        let line = 3.0 * w.renderer.ui_h as f64;
        let (dx, dy, fingers) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x as f64 * line, y as f64 * line, false),
            MouseScrollDelta::PixelDelta(p) => (p.x, p.y, true),
        };
        let (dx, dy) = ((dx * speed) as f32, (dy * speed) as f32);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let zooms = !fingers || self.modifiers.super_key() || self.modifiers.control_key();
        self.with_chat(id, |v, c| {
            if let Some(l) = v.larger() {
                match zooms {
                    true => l.zoom(dy / line as f32, (x, y)),
                    false => l.shift(dx, dy),
                }
                return;
            }
            if dx.abs() > dy.abs() && v.wheel_aside(x, y, dx) {
                return;
            }
            if dy == 0.0 {
                return;
            }
            if !v.dock.wheel(x, y, dy, c) {
                v.wheel(dy);
            }
        });
    }

    // ---- starting ----

    /// The program of a chat pane: `ring chat <args>` with the PATH of the
    /// user's shell.
    fn chat_spec(&self, args: Vec<String>, cwd: PathBuf) -> shell::SpawnSpec {
        let argv = program_argv(args);
        let mut spec = daemon::server::default_spec(&self.user, &argv, cwd);
        spec.program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ring"));
        spec.argv = argv;
        if let Some(p) = self.login_path.lock().ok().and_then(|p| p.clone()) {
            spec.env.retain(|(k, _)| k != "PATH");
            spec.env.push(("PATH".into(), p));
        }
        spec
    }

    /// Whether `cmd` opens as a chat: the setting, an agent Ringmaster can
    /// talk to, started plainly, here (a machine has no `ring`).
    fn opens_as_chat(&self, cmd: &str) -> bool {
        self.user.config.agent_view != "terminal"
            && chat::supports(&profiles::agent_of(&profiles::load().0, cmd))
            && self.spawn_machine().is_none()
    }

    /// A new tab with a chat; `args` as after `ring chat`.
    fn start_chat(&mut self, args: &str) {
        let cwd = if win_ref!(self).is_some_and(|w| !w.empty) {
            self.inherited_cwd(self.user.config.tab_inherit_cwd)
        } else {
            self.user.config.start_dir()
        };
        self.start_chat_in(args, cwd);
    }

    fn start_chat_in(&mut self, args: &str, cwd: PathBuf) {
        self.open_chat(chat_words(args), cwd, false);
    }

    /// A new agent the way the person likes them: a chat or its terminal,
    /// in a new tab or `beside` the focused pane.
    fn open_agent(&mut self, agent: &str, cwd: PathBuf, beside: bool) {
        match self.opens_as_chat(agent) {
            true => self.open_chat(chat_words(agent), cwd, beside),
            false => self.agent_terminal(agent, cwd, beside),
        }
    }

    fn agent_terminal(&mut self, cmd: &str, cwd: PathBuf, beside: bool) {
        let id = cmd.split_whitespace().next().unwrap_or_default();
        if let Err(e) = profiles::resolve(id) {
            return self.error_toast("Couldn't start it", &e);
        }
        let line = match self.spawn_machine().is_some() {
            // No `ring` and no agents.toml there.
            true => cmd.replacen(id, &profiles::agent_of(&profiles::load().0, id), 1),
            false => profiles::shell_line(&profiles::load().0, cmd),
        };
        let space = win_ref!(self).is_none_or(|w| w.empty);
        let made = if beside && !space {
            let right = engine::layout::Direction::Right;
            self.split_at(right, cwd, None).ok_or_else(|| "No room for another pane".to_string())
        } else {
            self.new_tab(cwd, None, space)
        };
        match made {
            // The shell reads it once it's ready (typed ahead), so it stays
            // a shell after the agent exits.
            Ok(id) => self.type_into(id, &line),
            Err(e) => self.error_toast("Couldn't start it", &e),
        }
        self.redraw_all();
    }

    /// A chat in a new tab, or `beside` the focused pane.
    fn open_chat(&mut self, args: Vec<String>, cwd: PathBuf, beside: bool) {
        let id = args.first().map_or("", String::as_str);
        match profiles::resolve(id) {
            Ok(p) if chat::supports(&p.agent) => {}
            Ok(_) => return self.error_toast("No chat for this agent", id),
            Err(e) => return self.error_toast("Couldn't start it", &e),
        }
        if self.spawn_machine().is_some() {
            self.error_toast("No chats on machines yet", "The agent runs in its terminal there");
            return;
        }
        let space = win_ref!(self).is_none_or(|w| w.empty);
        self.chat_next = Some(args);
        let made = if beside && !space {
            let right = engine::layout::Direction::Right;
            let made = self.split_at(right, cwd, None);
            made.map(|_| ()).ok_or_else(|| "No room for another pane".into())
        } else {
            self.new_tab(cwd, None, space).map(|_| ())
        };
        self.chat_next = None;
        if let Err(e) = made {
            self.error_toast("Couldn't start it", &e);
        }
        self.redraw_all();
    }

    /// The focused agent as a chat instead of its terminal, or back: the
    /// same session in the same place.
    fn toggle_chat(&mut self) -> bool {
        const TITLE: &str = "Couldn't switch";
        let Some(w) = win_ref!(self) else {
            return false;
        };
        let pane = w.focused;
        let Some(p) = w.panes.get(&pane) else {
            return false;
        };
        let working = match &p.term.chat {
            Some(c) => c.state == chat::model::State::Working,
            None => p.status.as_ref().is_some_and(|s| s.state == "working"),
        };
        let shown = p.term.chat.is_some();
        let agent = match &p.term.chat {
            Some(c) => Some(c.agent.clone()),
            None => pane_agent(p, &self.core_infos),
        };
        let own = pane_profile(p);
        let session = p.status.as_ref().map(|s| s.session.clone()).unwrap_or_default();
        let cwd = Self::pane_cwd(p).unwrap_or_else(|| self.user.config.start_dir());
        let Some(agent) = agent else {
            self.error_toast(TITLE, "No agent runs in this terminal");
            return false;
        };
        if !chat::supports(&agent) {
            self.error_toast(TITLE, &format!("No chat for {} yet", agents::display_name(&agent)));
            return false;
        }
        if !shown && self.spawn_machine().is_some() {
            self.error_toast(TITLE, "Agents on machines run in their terminal");
            return false;
        }
        if working && !self.confirmed {
            let (Some(wid), Some(w)) = (self.active, win_ref!(self)) else {
                return false;
            };
            let proxy = self.proxy.clone();
            os::confirm_sheet(
                &w.window,
                "Stop what the agent does now?",
                "It is working. Switching ends this turn; the conversation goes on in the other view.",
                "Switch",
                move || {
                    let _ = proxy.send_event(UserEvent::ConfirmClose(wid, Action::ToggleChat));
                },
            );
            return true;
        }
        if shown {
            return self.switch_view(pane, None);
        }
        let id = own.unwrap_or_else(|| agent.clone());
        if !session.is_empty() {
            return self.switch_view(pane, Some(format!("{id} --resume {session}")));
        }
        let of = match profiles::resolve(&id) {
            Ok(p) => p,
            Err(e) => {
                self.error_toast(TITLE, &e);
                return false;
            }
        };
        // The agent didn't say which session it is: the one this folder
        // used last (some agents have to be asked, which takes a moment).
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let last = chat::history::list(&of, &cwd.to_string_lossy());
            let args = match last.first() {
                Some(s) => format!("{id} --resume {}", s.id),
                None => id,
            };
            let _ = proxy.send_event(UserEvent::SwitchToChat(pane, args));
        });
        true
    }

    /// Puts a chat (`ring chat <args>`), or with None the agent's own
    /// interface, in the place of pane `old`.
    fn switch_view(&mut self, old: PaneId, chat: Option<String>) -> bool {
        let Some(w) = win!(self) else {
            return false;
        };
        // Its tab first: the new pane goes where the old one is.
        if let Some(tab) = w.tab_of_pane(old)
            && tab != w.book.current
        {
            w.show_tab(tab);
        }
        let Some(p) = w.panes.get(&old) else {
            return false;
        };
        let cwd = Self::pane_cwd(p);
        let (cols, rows) = (p.term.cols(), p.term.rows());
        let command = p
            .term
            .chat
            .as_ref()
            .map(|c| terminal_command(c.id(), &c.agent, &c.session));
        let cwd = cwd.unwrap_or_else(|| self.user.config.start_dir());
        self.chat_next = chat.as_deref().map(chat_words);
        let made = self.spawn_pane(cols, rows, cwd);
        self.chat_next = None;
        let (id, pane) = match made {
            Ok(p) => p,
            Err(e) => {
                self.error_toast("Couldn't switch", &e);
                return false;
            }
        };
        let Some(w) = win!(self) else { return false };
        w.layout.replace(old, id);
        w.panes.remove(&old);
        w.panes.insert(id, pane);
        w.set_focus(id);
        w.relayout();
        if chat.is_none()
            && let Some(c) = command
        {
            self.type_into(id, &profiles::shell_line(&profiles::load().0, &c));
        }
        self.redraw_all();
        true
    }

    // ---- saved sessions ----

    /// The list of saved sessions of the agents in this folder.
    fn chat_history(&mut self) {
        let Some(w) = win!(self) else { return };
        let wid = w.window.id();
        let mut list = palette::Palette::goto(Vec::new());
        list.caption = Some("Continue a session".into());
        list.list = palette::List::Sessions;
        w.popup = None;
        w.palette = Some(list);
        w.window.request_redraw();
        self.ask_sessions(wid, true);
    }

    /// Continues a saved session, as agents open: a chat or a terminal.
    fn continue_session(&mut self, args: &str, dir: PathBuf) {
        let cwd = if dir.is_dir() {
            dir
        } else {
            self.inherited_cwd(true)
        };
        let agent = args.split_whitespace().next().unwrap_or_default();
        let id = args.rsplit(' ').next().unwrap_or_default();
        // Two programs in one session would write over each other.
        if let Some(pane) = self.pane_of_session(id) {
            return self.show_pane(pane);
        }
        if self.opens_as_chat(agent) {
            return self.start_chat_in(args, cwd);
        }
        let all = profiles::load().0;
        let of = profiles::agent_of(&all, agent);
        let command = profiles::shell_line(&all, &terminal_command(agent, &of, id));
        let space = win_ref!(self).is_none_or(|w| w.empty);
        match self.new_tab(cwd, None, space) {
            Ok(id) => self.type_into(id, &command),
            Err(e) => self.error_toast("Couldn't start it", &e),
        }
        self.redraw_all();
    }
}

/// Writes a pasted picture where the agent can read it.
fn keep_picture(png: &[u8]) -> std::io::Result<PathBuf> {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster")
        .join("pasted");
    std::fs::create_dir_all(&dir)?;
    for f in std::fs::read_dir(&dir)?.flatten() {
        let old = f
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|e| e > PASTED_KEEP));
        if old && f.path().extension().is_some_and(|e| e == "png") {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let path = dir.join(format!("picture-{}.png", chat::host::now_ms()));
    std::fs::write(&path, png)?;
    Ok(path)
}

#[cfg(test)]
mod chat_ui_tests {
    use super::*;

    #[test]
    fn keys_go_to_the_chat_or_the_window() {
        use winit::keyboard::NamedKey as N;
        let press = |key: Key, physical, mods: &str, mac| {
            let mut m = ChatMods {
                cmd: mods.contains('m'),
                shift: mods.contains('s'),
                alt: mods.contains('a'),
                ctrl: mods.contains('c'),
            };
            let text = match &key {
                Key::Character(c) => Some(c.to_string()),
                _ => None,
            };
            let k = ChatKey {
                plain: key.clone(),
                key: &key,
                physical,
                text: text.as_deref(),
            };
            chat_press(&k, &mut m, mac).map(|p| (p, m.cmd, m.alt))
        };
        let ch = |c: &str| Key::Character(c.into());
        let text = |t: &str| Press::Text(t.into());
        assert_eq!(press(ch("ф"), Some('a'), "", true), Some((text("ф"), false, false)));
        // ⌘A and ⌘V on a Russian layout.
        assert_eq!(press(ch("ф"), Some('a'), "m", true), Some((text("a"), true, false)));
        assert_eq!(press(ch("м"), Some('v'), "m", true), Some((text("v"), true, false)));
        // The window's: splits, zoom, next tab, the palette.
        assert_eq!(press(Key::Named(N::ArrowLeft), None, "ma", true), None);
        assert_eq!(press(Key::Named(N::Enter), None, "ms", true), None);
        assert_eq!(press(Key::Named(N::Tab), None, "c", true), None);
        assert_eq!(press(ch("p"), Some('p'), "ms", true), None);
        assert_eq!(press(Key::Named(N::Enter), None, "m", true), Some((Press::Enter, true, false)));
        // Linux: Ctrl edits, Ctrl+Shift is the window's.
        assert_eq!(press(ch("v"), Some('v'), "c", false), Some((text("v"), true, false)));
        assert_eq!(press(ch("v"), Some('v'), "cs", false), None);
        assert_eq!(
            press(Key::Named(N::ArrowLeft), None, "c", false),
            Some((Press::Left, false, true))
        );
        assert_eq!(press(Key::Named(N::Enter), None, "c", false), Some((Press::Enter, true, false)));
    }

    #[test]
    fn places_links_and_commands() {
        assert_eq!(split_place("src/a.rs"), ("src/a.rs".into(), None));
        assert_eq!(split_place("src/a.rs:12"), ("src/a.rs".into(), Some(12)));
        assert_eq!(split_place("src/a.rs:12:3"), ("src/a.rs".into(), Some(12)));
        assert_eq!(split_place("a.rs#L7-L9"), ("a.rs".into(), Some(7)));
        assert!(opens_outside("https://example.com"));
        assert!(!opens_outside("file:///etc/passwd"));
        assert!(!opens_outside("javascript:alert(1)"));
        assert_eq!(terminal_command("claude", "claude", ""), "claude");
        assert!(terminal_command("claude", "claude", "ab-1").starts_with("claude --resume "));
        assert!(terminal_command("codex", "codex", "ab-1").starts_with("codex resume "));
        assert!(terminal_command("night", "codex", "ab-1").starts_with("night resume "));
    }
}
