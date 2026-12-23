// Browser panes (`browser/`) in the window: their web views, toolbar, keys
// and clicks. Included by main.rs.

use browser::notes::{Element, Note};
use browser::view::{Event as WebEvent, Page, Script as WebScript};
use browser::wire::Input as WebInput;
use chrome::WebHit;

/// What the window holds for one browser pane. The page's state itself is
/// the program's (`Term.web`).
struct Browser {
    /// None where no web view can be made.
    view: Option<webview::View>,
    window: WindowId,
    /// The last state told to the program.
    told: browser::view::Live,
    /// The address last on its way, for a reload after it failed.
    tried: String,
    failed: bool,
    ui: BrowserUi,
}

#[derive(Default)]
struct BrowserUi {
    /// The address being typed; `true` while it is selected as a whole.
    address: Option<(palette::Palette, bool)>,
    note: Option<NoteField>,
    /// Why something didn't happen, and an address the system's browser
    /// could open instead.
    notice: Option<(String, Option<String>)>,
    list: bool,
    annotating: bool,
    /// The page had the keyboard when something came over it or the person
    /// went elsewhere: it gets it back after that.
    keys_later: bool,
}

/// The words of a note being written.
struct NoteField {
    of: NoteOf,
    label: String,
    field: palette::Palette,
}

enum NoteOf {
    New { url: String, element: Box<Element> },
    Old(u32),
}

impl BrowserUi {
    /// A field takes what is typed.
    fn typing(&self) -> bool {
        self.address.is_some() || self.note.is_some()
    }
}

/// How `ring chat` or `ring browse` is started, from the words a new pane
/// was asked with (`chat_next`).
fn program_argv(words: Vec<String>) -> Vec<String> {
    let browse = words.first().is_some_and(|w| w == browser::SAVED);
    let mut argv = vec!["ring".to_string(), if browse { "browse" } else { "chat" }.into()];
    argv.extend(words.into_iter().skip(usize::from(browse)));
    argv
}

/// How presets and archives name such a pane.
fn program_command(words: &[String]) -> String {
    match words {
        [first, url, ..] if first == browser::SAVED => format!("{}{url}", browser::COMMAND),
        [first, ..] => format!("{CHAT_COMMAND}{first}"),
        [] => String::new(),
    }
}

/// The words for a launch command that is one of those, else None.
fn program_args(command: &str) -> Option<Vec<String>> {
    if let Some(url) = command.strip_prefix(browser::COMMAND) {
        return Some(vec![browser::SAVED.into(), url.trim().into()]);
    }
    command.strip_prefix(CHAT_COMMAND).map(chat_words)
}

/// What a session file keeps to start the pane's program again.
fn saved_program(p: &Pane) -> Option<String> {
    let page = p.term.web.as_ref();
    let browse = page.map(|w| format!("{} {}", browser::SAVED, w.url));
    browse.or_else(|| p.term.chat.as_ref().map(|c| c.again()))
}

/// Whether `ring browse` is what runs in the pane now.
fn browses(p: &Pane) -> bool {
    let front = procs::in_front(p.pty.pid());
    front.is_some_and(|pid| browser::is_browse(&procs::args(pid)))
}

fn web_parts(r: &Renderer, rect: Rect, row: bool) -> browser::view::Parts {
    let px = r.scale().round().max(1.0) as usize;
    browser::view::parts(rect, r.ui_h * 2, row, px * 3)
}

/// A browser pane's toolbar, its line below, and its list of notes. The
/// page itself is the web view above.
fn draw_browser(
    p: &mut chrome::Painter<'_, '_, Ui>,
    rect: Rect,
    id: PaneId,
    page: &Page,
    b: Option<&Browser>,
) {
    let ui = b.map(|b| &b.ui);
    let note = ui.and_then(|u| u.note.as_ref());
    let notice = ui.and_then(|u| u.notice.as_ref());
    let under = match (note, notice) {
        (Some(n), _) => Some(chrome::WebRow::Note {
            label: &n.label,
            field: &n.field,
        }),
        (None, Some((text, open))) => Some(chrome::WebRow::Notice {
            text,
            open: open.is_some(),
        }),
        (None, None) => None,
    };
    let parts = web_parts(p.r, rect, under.is_some());
    let bg = p.c.bg;
    p.fill(rect, bg);
    p.hit(rect, Ui::Focus(id));
    let bar = chrome::WebBar {
        url: &page.url,
        loading: page.loading,
        back: page.back,
        forward: page.forward,
        notes: page.notes.len(),
        annotating: ui.is_some_and(|u| u.annotating),
        list: ui.is_some_and(|u| u.list),
        address: ui.and_then(|u| u.address.as_ref()).map(|(f, all)| (f, *all)),
    };
    let hit = move |h| Ui::Web(id, h);
    chrome::browser_bar(p, parts.bar, &bar, parts.row, under.as_ref(), &hit);
    // Where the web view goes: what is drawn after this lies over it.
    p.hit(parts.page, Ui::Web(id, WebHit::Page));
    if ui.is_some_and(|u| u.list) {
        let notes: Vec<(u32, String, &str)> = page
            .notes
            .iter()
            .map(|n| (n.id, n.element.label(), n.words.as_str()))
            .collect();
        chrome::browser_notes(p, parts.page, &notes, &hit);
    }
}

/// The parts of the interface drawn over pane `id`'s page.
fn drawn_over(hits: &[(Rect, Ui)], id: PaneId, page: Rect) -> Vec<Rect> {
    let marker = Ui::Web(id, WebHit::Page);
    let Some(at) = hits.iter().position(|(_, u)| *u == marker) else {
        return Vec::new();
    };
    hits[at + 1..]
        .iter()
        .filter(|(r, u)| {
            !matches!(u, Ui::Web(of, _) if *of == id) && browser::view::overlap(*r, page)
        })
        .map(|(r, _)| *r)
        .collect()
}

impl App {
    /// A new tab with a page; `typed` as in the address field.
    fn open_browser(&mut self, typed: &str) {
        const TITLE: &str = "Couldn't open the browser";
        let port = typed.strip_prefix("localhost:").and_then(|p| p.parse::<u16>().ok());
        let url = match port {
            // As the server printed it (https, a path).
            Some(port) => {
                let here = self.space_panes();
                let mut found = top::ports_of(&self.first_programs());
                found.retain(|(_, p)| p.number == port);
                found.sort_by_key(|(id, _)| !here.contains(id));
                self.port_address(port, found.first().map(|(id, _)| *id))
            }
            None => match browser::view::address(typed) {
                Ok(u) => u,
                Err(why) => return self.error_toast(TITLE, &why),
            },
        };
        if !cfg!(target_os = "macos") {
            if url == browser::view::BLANK {
                return self.error_toast(TITLE, "Browser tabs are on macOS only");
            }
            return open_outside(&url);
        }
        if self.spawn_machine().is_some() {
            return self.error_toast(TITLE, "Browser tabs open in spaces of this computer");
        }
        let empty = win_ref!(self).is_none_or(|w| w.empty);
        let cwd = match empty {
            true => self.user.config.start_dir(),
            false => self.inherited_cwd(true),
        };
        self.chat_next = Some(vec![browser::SAVED.into(), url]);
        let made = self.new_tab(cwd, None, empty);
        self.chat_next = None;
        if let Err(e) = made {
            self.error_toast(TITLE, &e);
        }
        self.redraw_all();
    }

    /// Keeps the web views in step with the panes: made, told, placed over
    /// their pane or hidden, and removed with it.
    fn sync_browsers(&mut self) {
        let any = self
            .wins
            .values()
            .any(|w| w.panes.values().any(|p| p.term.web.is_some()));
        if !any && self.browsers.is_empty() {
            return;
        }
        // A closed pane or tab that Undo may bring back keeps its page.
        let stashed: HashSet<PaneId> = self
            .stash
            .keys()
            .copied()
            .chain(self.tab_stash.values().flat_map(|t| t.panes.iter().map(|p| p.0)))
            .collect();
        let wins = &self.wins;
        self.browsers.retain(|id, _| {
            stashed.contains(id)
                || wins
                    .values()
                    .any(|w| w.panes.get(id).is_some_and(|p| p.term.web.is_some()))
        });
        for id in &stashed {
            if let Some(b) = self.browsers.get_mut(id)
                && let Some(w) = self.wins.get(&b.window)
                && let Some(view) = &mut b.view
            {
                view.show(&w.window, None, &[]);
            }
        }
        let glass = self.glass_ok && self.user.config.liquid_glass;
        let inspect = self.user.config.web_inspector;
        if self.web_keys.is_empty() {
            self.web_keys = Rc::new(self.user.keybinds.first_keys());
        }
        let pending = !(self.pending_keys.is_empty() && self.key_tables.is_empty());
        for (wid, w) in &mut self.wins {
            let panes: Vec<PaneId> = w
                .panes
                .iter()
                .filter(|(_, p)| p.term.web.is_some())
                .map(|(id, _)| *id)
                .collect();
            for id in panes {
                // A page is opened for `ring browse` only, never for a file
                // that somebody printed.
                if !self.browsers.contains_key(&id) && !browses(&w.panes[&id]) {
                    if let Some(p) = w.panes.get_mut(&id) {
                        p.term.web = None;
                    }
                    w.window.request_redraw();
                    continue;
                }
                let url = w.panes[&id].term.web.as_ref().map(|p| p.url.clone());
                let url = url.unwrap_or_default();
                let b = self.browsers.entry(id).or_insert_with(|| {
                    let proxy = self.proxy.clone();
                    let wake = move || {
                        let _ = proxy.send_event(UserEvent::Web);
                    };
                    let view = webview::View::new(&w.window, &url, inspect, wake);
                    let mut ui = BrowserUi::default();
                    if url == browser::view::BLANK {
                        ui.address = Some((palette::Palette::new(), false));
                    }
                    w.window.request_redraw();
                    Browser {
                        view,
                        window: *wid,
                        told: browser::view::Live {
                            url: url.clone(),
                            ..Default::default()
                        },
                        tried: url.clone(),
                        failed: false,
                        ui,
                    }
                });
                b.window = *wid;
                let Some(view) = &mut b.view else { continue };
                let events = view.events();
                if !events.is_empty() {
                    w.window.request_redraw();
                }
                for event in events {
                    match event {
                        WebEvent::Changed | WebEvent::Script(WebScript::Moved) => {}
                        WebEvent::Loaded => {
                            (b.failed, b.ui.notice) = (false, None);
                            if b.ui.annotating {
                                view.annotate(true);
                            }
                        }
                        WebEvent::Script(WebScript::Cancelled) => b.ui.annotating = false,
                        WebEvent::Script(WebScript::Picked(element)) => {
                            // Only the person's Annotate asks for one.
                            if b.ui.annotating {
                                b.ui.annotating = false;
                                b.ui.list = false;
                                b.ui.address = None;
                                b.ui.note = Some(NoteField {
                                    label: element.label(),
                                    of: NoteOf::New {
                                        url: view.live().url,
                                        element: Box::new(element),
                                    },
                                    field: palette::Palette::new(),
                                });
                                w.set_focus(id);
                            }
                        }
                        WebEvent::Refused(why) => b.ui.notice = Some((why, None)),
                        WebEvent::Failed(why) => {
                            (b.failed, b.ui.notice) = (true, Some((why, None)));
                        }
                        WebEvent::Download(url) => {
                            let why = "Downloads aren't saved here".to_string();
                            b.ui.notice = Some((why, Some(url)));
                        }
                    }
                }
                if view.took_click() {
                    b.ui.address = None;
                    if w.focused != id && w.peek.is_none() {
                        w.set_focus(id);
                        w.window.request_redraw();
                    }
                }
                let mut live = view.live();
                if live.url.is_empty() {
                    // Nothing has loaded: the address asked for stands.
                    live.url = b.tried.clone();
                } else if live.loading {
                    b.tried = live.url.clone();
                }
                if live != b.told
                    && let Some(p) = w.panes.get_mut(&id)
                {
                    p.pty.write(&browser::wire::encode(&live.input()));
                    b.told = live;
                }

                let rects = w.rects();
                let rect = rects.iter().find(|(p, _)| *p == id).map(|(_, r)| *r);
                let seen = !w.occluded && !w.retired && w.closed_until.is_none();
                let row = b.ui.note.is_some() || b.ui.notice.is_some();
                let page = rect.map(|r| web_parts(&w.renderer, r, row).page);
                let over = page.map_or_else(Vec::new, |page| drawn_over(&w.hits, id, page));
                // A floating pane is drawn under the page, glass or not.
                let frames = w.frames();
                let above = frames.iter().position(|(p, _)| *p == id).unwrap_or(0);
                let floating = w.layout.is_floating(id);
                let covered = page.is_some_and(|page| {
                    !w.zoomed
                        && frames.iter().enumerate().any(|(i, (p, r))| {
                            *p != id
                                && w.layout.is_floating(*p)
                                && (!floating || i > above)
                                && browser::view::overlap(*r, page)
                        })
                });
                let gpu = w.presenter.scene();
                let hidden = !seen
                    || b.ui.list
                    || covered
                    // Without glass, menus and the rest are drawn under it.
                    || !(gpu && glass) && !over.is_empty()
                    || w.ghost.is_some()
                    || w.drop.is_some()
                    || w.inspector && w.focused == id;
                let had_keys = view.has_keys();
                view.show(&w.window, page.filter(|_| !hidden), &over);
                let modal = w.popup.is_some()
                    || w.palette.is_some()
                    || w.settings.is_some()
                    || w.space_form.is_some()
                    || w.cmd_form.is_some()
                    || w.notice.is_some();
                // The next key of a sequence is Ringmaster's as well.
                let away = hidden || modal || pending || b.ui.typing() || b.ui.list;
                view.keys(w.focused == id && !away, &self.web_keys);
                if had_keys && (away || w.focused != id) {
                    view.give_keys_back(&w.window);
                    b.ui.keys_later = true;
                } else if !away && w.focused == id && std::mem::take(&mut b.ui.keys_later) {
                    view.take_keys();
                }
            }
        }
    }

    /// The focused pane, if it is a browser.
    fn browser_focused(&self) -> Option<PaneId> {
        let w = win_ref!(self)?;
        let p = w.panes.get(&w.focused)?;
        p.term.web.is_some().then_some(w.focused)
    }

    /// Tells the program of pane `id`.
    fn tell_browser(&mut self, id: PaneId, input: &WebInput) {
        if let Some(p) = self.wins.values_mut().find_map(|w| w.panes.get_mut(&id)) {
            p.pty.write(&browser::wire::encode(input));
        }
    }

    fn web_click(&mut self, id: PaneId, hit: WebHit) {
        let Some(w) = win!(self) else { return };
        w.set_focus(id);
        w.window.request_redraw();
        let Some(page) = w.panes.get(&id).and_then(|p| p.term.web.clone()) else {
            return;
        };
        let Some(b) = self.browsers.get_mut(&id) else {
            return;
        };
        if !matches!(hit, WebHit::Address | WebHit::Page) {
            b.ui.address = None;
        }
        match hit {
            WebHit::Page => {}
            WebHit::Back => b.view.iter().for_each(webview::View::back),
            WebHit::Forward => b.view.iter().for_each(webview::View::forward),
            WebHit::Stop => b.view.iter().for_each(webview::View::stop),
            WebHit::Reload => {
                b.ui.notice = None;
                if let Some(view) = &b.view {
                    // A page that never loaded has nothing to reload.
                    match b.failed || view.live().url.is_empty() {
                        true => view.load(&b.tried),
                        false => view.reload(),
                    }
                }
            }
            WebHit::Address => {
                if b.ui.address.is_none() {
                    let mut field = palette::Palette::new();
                    if page.url != browser::view::BLANK {
                        field.insert(&page.url);
                    }
                    b.ui.address = Some((field, true));
                }
                b.ui.note = None;
            }
            WebHit::Annotate => {
                b.ui.annotating = !b.ui.annotating;
                b.ui.list = false;
                b.ui.note = None;
                if let Some(view) = &b.view {
                    view.annotate(b.ui.annotating);
                }
            }
            WebHit::Notes => b.ui.list = !b.ui.list,
            WebHit::Send => self.send_notes(None, &page),
            WebHit::Outside => open_outside(&page.url),
            WebHit::NoteField => {}
            WebHit::NoteSave => self.save_note(id),
            WebHit::NoteCancel => b.ui.note = None,
            WebHit::NoticeOpen => {
                if let Some((_, Some(url))) = b.ui.notice.take() {
                    open_outside(&url);
                }
            }
            WebHit::NoticeClose => b.ui.notice = None,
            WebHit::Edit(note) => {
                if let Some(n) = page.notes.iter().find(|n| n.id == note) {
                    let mut field = palette::Palette::new();
                    field.insert(&n.words);
                    b.ui.note = Some(NoteField {
                        of: NoteOf::Old(note),
                        label: n.element.label(),
                        field,
                    });
                }
            }
            WebHit::Delete(note) => self.tell_browser(id, &WebInput::Delete { id: note }),
            WebHit::Clear => self.tell_browser(id, &WebInput::Clear),
        }
    }

    fn save_note(&mut self, id: PaneId) {
        let Some(b) = self.browsers.get_mut(&id) else {
            return;
        };
        // No words yet: the field stays.
        if b.ui.note.as_ref().is_none_or(|n| n.field.query.trim().is_empty()) {
            return;
        }
        let Some(n) = b.ui.note.take() else { return };
        let words = n.field.query;
        let input = match n.of {
            NoteOf::New { url, element } => WebInput::Note {
                note: Note {
                    id: 0,
                    url,
                    element: *element,
                    words,
                }
                .clipped(),
            },
            NoteOf::Old(id) => WebInput::Edit {
                id,
                words: browser::notes::clip(&words, 2000),
            },
        };
        self.tell_browser(id, &input);
    }

    /// The notes go to an agent the way other text does; the person sends.
    fn send_notes(&mut self, to: Option<&str>, page: &Page) {
        if page.notes.is_empty() {
            return self.error_toast("Send to Agent", "No notes yet: press Annotate first");
        }
        let piece = chat::said::Piece {
            name: "Notes on a web page".into(),
            text: browser::notes::message(&page.notes),
        };
        self.send_to_agent(to, Some(piece));
    }

    /// Keys for a browser pane's fields. False: not taken.
    fn browser_key(&mut self, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let Some(id) = self.browser_focused() else {
            return false;
        };
        let cmd = self.modifiers.super_key();
        let plain = !(cmd || self.modifiers.control_key());
        let edit = self.edit_key(event);
        let paste = cmd && input::physical_char(event.physical_key) == Some('v');
        let enter = event.logical_key == Key::Named(NamedKey::Enter);
        let esc = event.logical_key == Key::Named(NamedKey::Escape);
        let Some(b) = self.browsers.get_mut(&id) else {
            return false;
        };
        let ui = &mut b.ui;
        if esc && (ui.typing() || ui.list || ui.annotating || ui.notice.is_some()) {
            if ui.annotating
                && let Some(view) = &b.view
            {
                view.annotate(false);
            }
            if ui.typing() {
                (ui.address, ui.note) = (None, None);
            } else {
                (ui.list, ui.annotating, ui.notice) = (false, false, None);
            }
        } else if enter && ui.note.is_some() {
            self.save_note(id);
        } else if enter && let Some((field, _)) = &ui.address {
            match browser::view::address(&field.query) {
                Ok(url) => {
                    if let Some(view) = &b.view {
                        view.load(&url);
                    }
                    (b.tried, ui.notice) = (url, None);
                    ui.keys_later = true;
                }
                Err(why) => ui.notice = Some((why, None)),
            }
            ui.address = None;
        } else if !ui.typing() {
            return false;
        } else {
            let typed = event.text.as_deref();
            let typed = typed.filter(|t| plain && !t.chars().any(char::is_control));
            let text = match paste {
                true => pbpaste().map(|t| t.lines().collect::<Vec<_>>().join(" ")),
                false => typed.map(str::to_string),
            };
            if let Some(t) = text.filter(|_| paste || edit.is_none()) {
                type_in(ui, &t);
            } else if let Some(e) = edit {
                if let Some(n) = &mut ui.note {
                    n.field.edit(e);
                } else if let Some((field, all)) = &mut ui.address {
                    let erase = matches!(e, palette::Edit::Backspace | palette::Edit::Delete);
                    if *all && erase {
                        *field = palette::Palette::new();
                    } else {
                        field.edit(e);
                    }
                    *all = false;
                }
            } else if !plain {
                return false;
            }
        }
        if let Some(w) = win!(self) {
            w.window.request_redraw();
        }
        true
    }

    /// The menu's editing commands in a browser pane go to its field or its
    /// page, never to the program.
    fn browser_action(&mut self, action: &Action) -> Option<bool> {
        if let Action::OpenBrowser(typed) = action {
            self.open_browser(typed);
            return Some(true);
        }
        let w = win_ref!(self)?;
        // What is open over the pane takes these first.
        if w.palette.is_some() || w.settings.is_some() || w.space_form.is_some() || w.cmd_form.is_some()
        {
            return None;
        }
        let id = self.browser_focused()?;
        let page = win_ref!(self)?.panes.get(&id)?.term.web.clone()?;
        let b = self.browsers.get_mut(&id)?;
        let keys = b.view.as_ref().is_some_and(webview::View::has_keys);
        let what = match action {
            // What was typed into the page; else a closed tab, as anywhere.
            Action::Undo | Action::Redo => {
                let redo = matches!(action, Action::Redo);
                let page = b.view.as_ref().filter(|_| keys && !b.ui.typing());
                return page.is_some_and(|v| v.undo(redo)).then_some(true);
            }
            Action::CopyToClipboard => webview::Edit::Copy,
            Action::PasteFromClipboard => webview::Edit::Paste,
            Action::SelectAll => webview::Edit::SelectAll,
            Action::SendToAgent(to, None) => {
                if page.notes.is_empty() {
                    let piece = chat::said::Piece {
                        name: "A web page".into(),
                        text: page.url,
                    };
                    self.send_to_agent(to.as_deref(), Some(piece));
                } else {
                    self.send_notes(to.as_deref(), &page);
                }
                return Some(true);
            }
            _ => return None,
        };
        if b.ui.typing() {
            match what {
                webview::Edit::Paste => {
                    if let Some(t) = pbpaste() {
                        type_in(&mut b.ui, &t.lines().collect::<Vec<_>>().join(" "));
                    }
                }
                webview::Edit::Copy => {
                    let note = b.ui.note.as_ref().map(|n| &n.field);
                    let field = note.or(b.ui.address.as_ref().map(|a| &a.0));
                    if let Some(f) = field {
                        pbcopy(&f.query);
                    }
                }
                webview::Edit::SelectAll => {
                    if let Some((_, all)) = &mut b.ui.address {
                        *all = true;
                    }
                }
                webview::Edit::Cut => {}
            }
        } else if keys && let Some(view) = &b.view {
            view.edit(what);
        }
        self.redraw_all();
        Some(true)
    }
}

/// Types into the field that is open.
fn type_in(ui: &mut BrowserUi, text: &str) {
    if let Some(n) = &mut ui.note {
        n.field.insert(text);
    } else if let Some((field, all)) = &mut ui.address {
        if std::mem::take(all) {
            *field = palette::Palette::new();
        }
        field.insert(text);
    }
}

#[cfg(test)]
mod browser_ui_tests {
    use super::*;

    #[test]
    fn a_browser_pane_starts_again_from_its_saved_words() {
        let words = program_args("ring browse http://localhost:1/?a=1&b=2").unwrap();
        assert_eq!(words, [browser::SAVED, "http://localhost:1/?a=1&b=2"]);
        assert_eq!(
            program_command(&words),
            "ring browse http://localhost:1/?a=1&b=2"
        );
        assert_eq!(
            program_argv(words),
            ["ring", "browse", "http://localhost:1/?a=1&b=2"]
        );
        // As the session file keeps it.
        let saved = chat_words("@browse https://a.example/");
        assert_eq!(
            program_argv(saved),
            ["ring", "browse", "https://a.example/"]
        );
        let chat = program_args("ring chat claude --resume x").unwrap();
        assert_eq!(program_command(&chat), "ring chat claude");
        assert_eq!(
            program_argv(chat),
            ["ring", "chat", "claude", "--resume", "x"]
        );
        assert_eq!(program_args("cargo run"), None);
    }

    #[test]
    fn what_is_drawn_after_a_page_lies_over_it() {
        let page = Rect {
            x: 0,
            y: 40,
            w: 100,
            h: 100,
        };
        let at = |x, y| Rect { x, y, w: 10, h: 10 };
        let hits = vec![
            (at(0, 40), Ui::None),
            (page, Ui::Web(1, WebHit::Page)),
            (at(5, 50), Ui::Web(1, WebHit::Delete(1))),
            (at(20, 60), Ui::PopupClose),
            (at(500, 60), Ui::NewMenu),
        ];
        assert_eq!(drawn_over(&hits, 1, page), [at(20, 60)]);
        assert_eq!(drawn_over(&hits, 2, page), []);
    }
}
