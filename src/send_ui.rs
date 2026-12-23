// Send to Agent: a terminal's selection, else its last command with what it
// printed (of a chat: the selection, else the last answer) goes to where an
// agent takes its messages. It is never sent: the person says what they
// want with it first.

use chat::said::{self, Piece};

/// A pane at least so wide shares its place with a new agent, so what it
/// is about stays in view.
const BESIDE_COLS: usize = 110;

impl App {
    /// `to`: a pane ("p12"), a terminal ("t5"), or an agent's command for a
    /// new one; None asks. `piece`: what the menu was opened for.
    fn send_to_agent(&mut self, to: Option<&str>, piece: Option<Piece>) {
        const TITLE: &str = "Send to Agent";
        let piece = match piece.map_or_else(|| self.text_for_agent(), Ok) {
            Ok(p) => p,
            Err(why) => return self.error_toast(TITLE, why),
        };
        let Some(to) = to else {
            return self.pick_agent(piece);
        };
        match self.pane_called(to) {
            Some(id) => self.give(id, piece),
            None if agents::is_agent(to) => self.give_new(to, piece),
            None => self.error_toast(TITLE, &format!("No agent or terminal is called {to}")),
        }
    }

    /// A pane by its number ("p12") or its terminal ("t5").
    fn pane_called(&self, name: &str) -> Option<PaneId> {
        let mut panes = self.open_windows().flat_map(|(_, w)| &w.panes);
        let named =
            |id: &PaneId, p: &Pane| format!("p{id}") == name || p.pty.core_id() == Some(name);
        panes.find(|(id, p)| named(id, p)).map(|(id, _)| *id)
    }

    /// What the person most likely means in the focused pane.
    fn text_for_agent(&self) -> Result<Piece, &'static str> {
        const NOTHING: &str = "Select some text or run a command first";
        let w = win_ref!(self).ok_or(NOTHING)?;
        let p = w.panes.get(&w.focused).ok_or(NOTHING)?;
        let some = |t: Option<String>| t.filter(|t| !t.trim().is_empty());
        let piece = |name: String, text: String| Ok(Piece { name, text });
        if let Some(c) = &p.term.chat {
            let who = agents::display_name(&c.agent);
            if let Some(t) = some(p.chat_view.borrow().selected()) {
                return piece(format!("From a chat with {who}"), t);
            }
            let said = c.last_answer().ok_or("This chat has no answer yet")?;
            return piece(format!("Answer of {who}"), said.to_string());
        }
        let front = pane_program(p, &self.core_infos).map(|n| {
            let name = n.rsplit('/').next().unwrap_or(&n).to_string();
            match agents::is_agent(&name) {
                true => agents::display_name(&name),
                false => name,
            }
        });
        let of = front.as_deref().unwrap_or("the terminal");
        if let Some(t) = some(p.term.selection_text()) {
            return piece(format!("From {of}"), t);
        }
        if let Some(t) = some(p.term.last_command()) {
            return piece(said::output_name(&p.ran, &t), said::output(&t));
        }
        if p.term.at_input {
            return Err(NOTHING);
        }
        // A full-screen program, or a shell without marks.
        let screen = some(Some(p.term.screen_text())).ok_or(NOTHING)?;
        piece(format!("Screen of {of}"), screen)
    }

    /// The agents that run, this space's first, then new ones.
    fn pick_agent(&mut self, piece: Piece) {
        let Some(w) = win_ref!(self) else { return };
        let (from, here) = (w.focused, (w.window.id(), w.book.current_space()));
        let mut list = Vec::new();
        for (wid, w) in self.open_windows() {
            for (id, p) in w.panes.iter().filter(|(id, _)| **id != from) {
                let chat = p.term.chat.as_ref().map(|c| c.agent.clone());
                let agent = chat.or_else(|| pane_agent(p, &self.core_infos));
                let (Some(agent), Some(tab)) = (agent, w.tab_of_pane(*id)) else {
                    continue;
                };
                let space = w.book.tab(tab).map_or(0, |t| t.space);
                let far = (*wid, space) != here;
                let name = agents::display_name(&agent);
                let title = p.title();
                let space = far.then(|| w.space_label(space));
                let title = (title != name && title != agent).then_some(title);
                let detail: Vec<String> = space.into_iter().chain(title).collect();
                list.push((far, *id, agent, name, detail.join(" · ")));
            }
        }
        list.sort_by_key(|(far, id, ..)| (*far, *id));
        let to = |to: String| Action::SendToAgent(Some(to), Some(Box::new(piece.clone())));
        let name = said::short(piece.name(), 30);
        let what = format!("{name} · {}", said::lines(&piece.text));
        let mut entries = vec![
            popup::Entry::heading("Send to Agent"),
            popup::Entry::hint(what),
        ];
        for (_, id, agent, name, detail) in &list {
            let mut e = popup::Entry::item(name, to(format!("p{id}")));
            (e.icon, e.detail) = (icons::find(agent), detail.clone());
            entries.push(e);
        }
        let new = self.installed_agents();
        if list.is_empty() && new.is_empty() {
            return self.error_toast("Send to Agent", "No coding agent was found on this Mac.");
        }
        if !list.is_empty() && !new.is_empty() {
            entries.push(popup::Entry::separator());
        }
        for cmd in new {
            let name = format!("New {}", agents::display_name(&cmd));
            let mut e = popup::Entry::item(name, to(cmd.clone()));
            e.icon = icons::find(&cmd);
            entries.push(e);
        }
        // From the keyboard it opens where the eyes are.
        let place = (self.key_at > self.press_at)
            .then(|| self.beside_text())
            .flatten();
        self.place_popup(entries, true, place);
        if place.is_some()
            && let Some(pop) = win!(self).and_then(|w| w.popup.as_mut())
        {
            pop.step(1);
        }
    }

    /// The end of the focused terminal's selection, else its cursor.
    fn beside_text(&self) -> Option<Rect> {
        let w = win_ref!(self)?;
        let p = w.panes.get(&w.focused)?;
        let (_, r) = w.rects().into_iter().find(|(id, _)| *id == w.focused)?;
        let (cw, ch) = (w.renderer.cell_w, w.renderer.cell_h);
        let row = match p.term.chat.is_some() {
            true => p.term.rows(),
            false => p.term.row_in_mind(),
        };
        let pad = w.renderer.padding_px();
        let y = (r.y + pad + row * ch).min(r.y + r.h.saturating_sub(ch));
        Some(Rect {
            x: r.x + pad + cw * 2,
            y,
            w: cw,
            h: ch + ch / 4,
        })
    }

    /// Text for the agent in a pane: beside the message in a chat, pasted
    /// into an agent's own terminal once that takes text.
    fn give(&mut self, id: PaneId, mut piece: Piece) {
        let find = |a: &App, id: PaneId| -> Option<PathBuf> {
            let mut wins = a.wins.values();
            Self::pane_cwd(wins.find_map(|w| w.panes.get(&id))?)
        };
        let from = win_ref!(self).map(|w| w.focused);
        let from = from.and_then(|p| find(self, p));
        // Paths in the text are of the folder it is from.
        if let (Some(from), Some(to), Some(home)) = (from, find(self, id), dirs::home_dir())
            && from != to
        {
            piece.name = format!("{} (in {})", piece.name(), spaceform::tilde(&from, &home));
        }
        self.show_pane(id);
        self.put_piece(id, piece);
    }

    fn put_piece(&mut self, id: PaneId, piece: Piece) {
        let Some(w) = self.wins.values_mut().find(|w| w.panes.contains_key(&id)) else {
            return;
        };
        w.window.request_redraw();
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        if p.term.chat.is_some() || p.launch.command.starts_with(CHAT_COMMAND) {
            p.chat_view
                .borrow_mut()
                .dock
                .add_piece(&piece.name, &piece.text);
            return;
        }
        let asks = agents::find_dialog(&p.term.screen_text()).is_some();
        let text = said::joined(&[piece], "") + "\n\n";
        self.add_draft(id, &text);
        if asks {
            let why = "The text comes after your answer".to_string();
            self.push_toast(
                "The agent asks something first".into(),
                why,
                "blocked",
                None,
            );
        }
    }

    /// A new agent in the folder of the focused terminal, with the text.
    fn give_new(&mut self, agent: &str, piece: Piece) {
        let Some(w) = win_ref!(self) else { return };
        let before = w.focused;
        let cols = w.panes.get(&before).map_or(0, |p| p.term.cols());
        let beside = !w.empty && cols >= BESIDE_COLS;
        let cwd = match w.empty {
            true => self.user.config.start_dir(),
            false => self.inherited_cwd(true),
        };
        self.open_agent(agent, cwd, beside);
        let made = win_ref!(self).map(|w| w.focused).filter(|id| *id != before);
        if let Some(id) = made {
            self.put_piece(id, piece);
        }
    }
}
