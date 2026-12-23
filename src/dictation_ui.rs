// Dictation in the window (`dictation/`): starting and stopping it, where the
// words go (a chat's composer, a terminal), permissions, its languages.
// Included by main.rs.

use dictation::system::{self as speech, Trouble};
use dictation::{Need, News, State as Speaking};

/// How often the microphone is looked at while it listens.
const DICTATION_TICK: Duration = Duration::from_millis(100);
/// How long the window may be without the focus at the start.
const FOCUS_BACK: Duration = Duration::from_secs(2);

struct Dictation {
    /// News of an earlier one isn't for this one.
    run: u64,
    win: WindowId,
    pane: PaneId,
    /// Into a chat's composer; else a terminal.
    chat: bool,
    /// None: macOS asks the person for permission.
    on: Option<Listening>,
    /// The language's name.
    language: String,
    /// The window had the focus since it began: losing it ends dictation.
    /// macOS's question may give it back a moment late.
    seen: bool,
    began: Instant,
    /// Text was pasted into the terminal before.
    pasted: bool,
    next: Instant,
}

struct Listening {
    session: dictation::Session,
    ear: speech::Microphone,
}

/// The languages that work here: looked up once, on a thread.
#[derive(Default)]
enum SpokenHere {
    #[default]
    Unknown,
    Looking,
    Known(Vec<dictation::Language>),
}

/// "English" of "English (United States)", unless the country matters.
fn short_language(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name)
}

impl Listening {
    fn listens(&self) -> bool {
        self.session.state() == Speaking::Listening
    }

    /// How loud it is, for pictures that move.
    fn level(&self) -> f32 {
        if os::reduce_motion() { 0.0 } else { self.ear.level() }
    }
}

/// How the microphone's button of a pane looks now.
fn mic_of(now: Option<&Dictation>, id: PaneId) -> chat::speech::Mic {
    use chat::speech::Mic;
    if !speech::AVAILABLE {
        return Mic::None;
    }
    match now.filter(|d| d.pane == id).map(|d| &d.on) {
        None => Mic::Off,
        Some(Some(l)) if l.listens() => Mic::On(l.level()),
        Some(_) => Mic::Busy,
    }
}

/// The bar over a terminal somebody dictates into.
fn dictation_bar(
    now: Option<&Dictation>,
    p: &mut chrome::Painter<Ui>,
    win: WindowId,
    rects: &[(PaneId, Rect)],
) {
    let Some(d) = now.filter(|d| d.win == win && !d.chat) else {
        return;
    };
    let (Some(l), Some((_, r))) = (&d.on, rects.iter().find(|(id, _)| *id == d.pane)) else {
        return;
    };
    let view = dictation::bar::View {
        heard: &l.session.text(),
        language: short_language(&d.language),
        level: l.level(),
        on: l.listens(),
    };
    dictation::bar::draw(p, *r, &view, &|h| match h {
        dictation::bar::Hit::Bar => Ui::None,
        dictation::bar::Hit::Language => Ui::Act(Action::DictationLanguage(String::new())),
        dictation::bar::Hit::Stop => Ui::Act(Action::ToggleDictation),
    });
}

impl App {
    /// Starts or stops dictating into the focused pane.
    fn toggle_dictation(&mut self) -> bool {
        if let Some(d) = &mut self.dictation {
            match &mut d.on {
                // The last words are shown a moment later.
                Some(l) if l.session.state() == Speaking::Listening => {
                    l.session.finish(chat::host::now_ms(), &mut l.ear);
                    self.dictation_show();
                }
                Some(_) => self.settle_dictation(),
                None => self.dictation = None,
            }
            self.redraw_all();
            return true;
        }
        const TITLE: &str = "Dictation can't start";
        let Some(w) = win_ref!(self).filter(|w| w.has_focus && !w.empty) else {
            return false;
        };
        let (win, pane) = (w.window.id(), w.focused);
        let Some(p) = w.panes.get(&pane) else {
            return false;
        };
        if p.read_only {
            self.error_toast(TITLE, "This terminal is read-only");
            return false;
        }
        let chat = p.term.chat.is_some();
        if let Err(why) = speech::ready() {
            self.error_toast(TITLE, why);
            return false;
        }
        self.dictations += 1;
        let run = self.dictations;
        self.dictation = Some(Dictation {
            run,
            win,
            pane,
            chat,
            on: None,
            language: String::new(),
            seen: false,
            began: Instant::now(),
            pasted: false,
            next: Instant::now(),
        });
        match speech::allowed() {
            Some(answer) => self.on_dictation(run, News::Answered(answer)),
            None => {
                let proxy = self.proxy.clone();
                speech::ask(move |answer| {
                    let _ = proxy.send_event(UserEvent::Dictation(run, News::Answered(answer)));
                });
            }
        }
        self.redraw_all();
        true
    }

    /// The language to dictate in: its code, or why there is none.
    fn dictation_code(&self) -> Result<String, String> {
        let set = self.user.config.dictation_language.trim();
        let known = speech::known();
        let own = speech::own_languages();
        let wanted = match set {
            "" | dictation::SYSTEM => own.first().map_or("en-US", String::as_str),
            code => code,
        };
        dictation::pick_language(wanted, &known).ok_or_else(|| wanted.to_string())
    }

    /// What the microphone, the recognizer or macOS says.
    fn on_dictation(&mut self, run: u64, news: News) {
        let Some(d) = self.dictation.as_mut().filter(|d| d.run == run) else {
            return;
        };
        self.active = Some(d.win);
        match (&mut d.on, news) {
            (None, News::Answered(Ok(()))) => self.start_dictation(),
            (None, News::Answered(Err(need))) => {
                self.dictation = None;
                let (what, why) = match need {
                    Need::Microphone => (
                        "Ringmaster may not use the microphone",
                        "Turn Ringmaster on under Privacy & Security > Microphone to dictate.",
                    ),
                    Need::Speech => (
                        "Ringmaster may not recognize speech",
                        "Turn Ringmaster on under Privacy & Security > Speech Recognition to \
                         dictate. Speech is turned into text on this Mac.",
                    ),
                };
                self.offer_settings(what, why, speech::permission_page(need));
            }
            (Some(l), news) => {
                l.session.hear(news, chat::host::now_ms(), &mut l.ear);
                self.dictation_show();
            }
            (None, _) => {}
        }
        self.redraw_all();
    }

    /// The person allowed it: the microphone goes on.
    fn start_dictation(&mut self) {
        let code = self.dictation_code();
        let Some(d) = &mut self.dictation else { return };
        let (run, proxy) = (d.run, self.proxy.clone());
        let opened = code
            .map_err(|code| Trouble::NoModel(speech::name(&code)))
            .and_then(|code| {
            speech::Microphone::open(&code, move |news| {
                let _ = proxy.send_event(UserEvent::Dictation(run, news));
            })
            .map(|ear| (code, ear))
        });
        let rules = dictation::Rules {
            silence: u64::from(self.user.config.dictation_silence) * 1000,
            phrases: !d.chat,
        };
        let started = opened.and_then(|(code, mut ear)| {
            dictation::Session::start(rules, chat::host::now_ms(), &mut ear)
                .map(|session| (code, Listening { session, ear }))
                .map_err(Trouble::Other)
        });
        match started {
            Ok((code, on)) => {
                d.language = speech::name(&code);
                d.on = Some(on);
                d.began = Instant::now();
                d.next = d.began + DICTATION_TICK;
                let (pane, chat) = (d.pane, d.chat);
                if chat {
                    self.with_chat(pane, |v, _| v.dock.hear_begin());
                }
            }
            Err(e) => {
                self.dictation = None;
                match e {
                    Trouble::NoModel(language) => self.offer_settings(
                        &format!("{language} can't be dictated on this Mac yet"),
                        "Turn on Dictation and add the language in System Settings > Keyboard > \
                         Dictation; macOS then downloads what it needs. Ringmaster never sends \
                         what you say to a server, so it needs that.",
                        speech::LANGUAGES_PAGE,
                    ),
                    Trouble::Other(why) => self.error_toast("Dictation can't start", &why),
                }
            }
        }
    }

    /// Says what is missing, with a button that opens the page for it.
    fn offer_settings(&mut self, what: &str, why: &str, page: &'static str) {
        let Some(w) = win_ref!(self) else { return };
        os::confirm_sheet(&w.window, what, why, "Open System Settings", move || {
            open_outside(page);
        });
    }

    /// Shows what was heard; ends it when it is over.
    fn dictation_show(&mut self) {
        let Some(d) = &mut self.dictation else { return };
        let (win, pane, chat) = (d.win, d.pane, d.chat);
        let Some(l) = &mut d.on else { return };
        let mut over = l.session.state() == Speaking::Over;
        let message = l.session.message();
        let wins = &mut self.wins;
        let target = wins.get_mut(&win).and_then(|w| w.panes.get_mut(&pane));
        match target {
            None => {
                l.session.settle(&mut l.ear);
                over = true;
            }
            Some(p) if chat => {
                let dock = &mut p.chat_view.borrow_mut().dock;
                if !dock.hear(&l.session.text()) {
                    // Somebody changed the text: it is theirs now.
                    l.session.settle(&mut l.ear);
                    over = true;
                }
                if over {
                    dock.speech.end();
                }
            }
            Some(p) => {
                let text = l.session.take_done();
                if !text.is_empty() {
                    let space = if d.pasted { " " } else { "" };
                    let text = format!("{space}{text}");
                    d.pasted = true;
                    // A question on the screen would take it for an answer.
                    if agents::find_dialog(&p.term.screen_text()).is_some() {
                        self.add_draft(pane, &text);
                    } else {
                        paste(p, &text);
                    }
                }
            }
        }
        if over {
            self.dictation = None;
        }
        if let Some(why) = message {
            self.push_toast("Dictation stopped".into(), why, "idle", None);
        }
    }

    /// Ends dictation at once; the words stay as they are shown. For all
    /// the person does besides speaking.
    fn settle_dictation(&mut self) {
        let Some(d) = &mut self.dictation else { return };
        match &mut d.on {
            Some(l) => {
                l.session.settle(&mut l.ear);
                self.dictation_show();
            }
            // macOS still asks: its answer starts nothing then.
            None => self.dictation = None,
        }
        self.redraw_all();
    }

    /// A key while somebody dictates. True: it did its work by ending that.
    fn dictation_key(&mut self, event: &KeyEvent) -> bool {
        if self.dictation.is_none() || is_modifier_key(&event.logical_key) {
            return false;
        }
        let mods = input::mods_bits(self.modifiers);
        let physical = input::physical_char(event.physical_key).map(|c| c.to_string());
        let physical = physical.and_then(|c| {
            input::trigger_for(&Key::Character(c.as_str().into()), mods)
        });
        let toggles = [input::trigger_for(&event.key_without_modifiers(), mods), physical]
            .into_iter()
            .flatten()
            .filter_map(|t| self.user.keybinds.lookup(&t))
            .any(|b| b.action == Action::ToggleDictation);
        if toggles {
            return false;
        }
        self.settle_dictation();
        // Esc would stop the agent's turn otherwise.
        event.logical_key == Key::Named(winit::keyboard::NamedKey::Escape)
    }

    /// A press of the mouse ends it, but not on its own buttons.
    fn dictation_press(&mut self) {
        let Some(d) = &self.dictation else { return };
        let (pane, chat) = (d.pane, d.chat);
        let own = matches!(
            self.ui_hit(),
            Some((_, Ui::Act(Action::ToggleDictation | Action::DictationLanguage(_))))
        );
        if !own && !(chat && self.mic_under_mouse() == Some(pane)) {
            self.settle_dictation();
        }
    }

    /// The chat whose microphone button the mouse is on.
    fn mic_under_mouse(&self) -> Option<PaneId> {
        if self.ui_hit().is_some() {
            return None;
        }
        let id = self.chat_under_mouse()?;
        let p = win_ref!(self)?.panes.get(&id)?;
        let (x, y) = (self.mouse.x, self.mouse.y);
        p.chat_view.borrow().dock.mic_at(x, y).map(|_| id)
    }

    /// Looks at the microphone, and whether the person still speaks to that
    /// pane; when to look again. No timer while nobody dictates.
    fn dictation_tick(&mut self, now: Instant) -> Option<Instant> {
        let d = self.dictation.as_ref()?;
        let w = self.wins.get(&d.win);
        let there = w.is_some_and(|w| w.focused == d.pane && w.panes.contains_key(&d.pane));
        // macOS's own question takes the focus.
        let asking = d.on.is_none();
        let here = w.is_some_and(|w| {
            let covered = w.palette.is_some()
                || w.popup.is_some()
                || w.settings.is_some()
                || w.space_form.is_some()
                || w.cmd_form.is_some()
                || w.notice.is_some();
            let late = !d.seen && now < d.began + FOCUS_BACK;
            (w.has_focus || late) && !covered
        });
        if !there || !(here || asking) {
            self.settle_dictation();
            return None;
        }
        if asking {
            return None;
        }
        let d = self.dictation.as_mut()?;
        if now >= d.next {
            d.next = now + DICTATION_TICK;
            let mut changed = false;
            if let Some(l) = &mut d.on {
                let (level, sound) = (l.ear.level(), l.ear.sound_at());
                let before = l.session.state();
                l.session
                    .tick(chat::host::now_ms(), level, sound, &mut l.ear);
                changed = l.session.state() != before;
            }
            if let Some(w) = self.wins.get(&d.win) {
                d.seen |= w.has_focus;
                // The microphone's light moves with the voice.
                if changed || !os::reduce_motion() {
                    w.window.request_redraw();
                }
            }
            self.dictation_show();
        }
        self.dictation.as_ref().map(|d| d.next)
    }

    // ---- languages ----

    /// Looks up which languages work here, unless that is known.
    fn look_for_languages(&self) {
        let mut here = self.spoken_here.borrow_mut();
        // macOS's framework is asked only where it may be.
        if matches!(*here, SpokenHere::Unknown) && speech::ready().is_ok() {
            *here = SpokenHere::Looking;
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                let _ = proxy.send_event(UserEvent::DictationLanguages(speech::languages()));
            });
        }
    }

    fn on_dictation_languages(&mut self, list: Vec<dictation::Language>) {
        *self.spoken_here.borrow_mut() = SpokenHere::Known(list);
        let entries = self.dictation_entries();
        for w in self.wins.values_mut() {
            // The menu that waits for them.
            if let Some(pop) = &mut w.popup
                && pop.entries.first().is_some_and(|e| e.label == LANGUAGE_MENU)
            {
                pop.entries = entries.clone();
            }
        }
        self.redraw_all();
    }

    /// Codes for the row in Settings.
    fn dictation_choices(&self) -> Vec<String> {
        self.look_for_languages();
        let mut codes = vec![dictation::SYSTEM.to_string()];
        if let SpokenHere::Known(list) = &*self.spoken_here.borrow() {
            codes.extend(list.iter().map(|l| l.code.clone()));
        }
        let set = &self.user.config.dictation_language;
        if !set.is_empty() && !codes.contains(set) {
            codes.push(set.clone());
        }
        codes
    }

    fn dictation_entries(&self) -> Vec<popup::Entry> {
        let set = match self.user.config.dictation_language.as_str() {
            "" => dictation::SYSTEM,
            s => s,
        };
        let item = |label: &str, code: &str, detail: &str| popup::Entry {
            symbol: (set == code).then_some("checkmark"),
            detail: detail.into(),
            ..popup::Entry::item(label, Action::DictationLanguage(code.into()))
        };
        let system = match speech::own_languages().first() {
            Some(c) => short_language(&speech::name(c)).to_string(),
            None => String::new(),
        };
        let mut entries = vec![
            popup::Entry::heading(LANGUAGE_MENU),
            item("The Mac's Language", dictation::SYSTEM, &system),
        ];
        match &*self.spoken_here.borrow() {
            SpokenHere::Known(list) => {
                let shown = list.iter().take(LANGUAGES_SHOWN);
                entries.extend(shown.map(|l| item(&l.name, &l.code, &l.code)));
                if list.is_empty() {
                    entries.push(popup::Entry::hint("No language works on this Mac yet"));
                }
                if list.len() > LANGUAGES_SHOWN {
                    entries.push(popup::Entry::item(
                        "All Languages…",
                        Action::Settings("dictation".into()),
                    ));
                }
            }
            SpokenHere::Looking => entries.push(popup::Entry::hint("Looking for languages…")),
            SpokenHere::Unknown => {}
        }
        entries.extend([
            popup::Entry::separator(),
            popup::Entry::item("Add a Language…", Action::DictationLanguage(ADD.into())),
            popup::Entry::hint("Speech becomes text on this Mac. Nothing is recorded or sent."),
        ]);
        entries
    }

    /// The menu of languages, where the mouse is.
    fn dictation_menu(&mut self) {
        self.settle_dictation();
        if let Err(why) = speech::ready() {
            return self.error_toast("Dictation can't start", why);
        }
        self.look_for_languages();
        let entries = self.dictation_entries();
        self.place_popup(entries, true, None);
    }

    /// `dictation_language:ru-RU`; without a code the menu.
    fn dictation_language(&mut self, code: &str) {
        match code {
            "" => self.dictation_menu(),
            ADD => open_outside(speech::LANGUAGES_PAGE),
            code => {
                let value = settings::theme_value(code);
                self.on_command_setting("dictation_language", &value);
            }
        }
    }
}

const LANGUAGE_MENU: &str = "Dictation Language";
/// The menu's row that opens System Settings.
const ADD: &str = "add";
/// A menu doesn't scroll; the rest is in Settings.
const LANGUAGES_SHOWN: usize = 14;
