// The sidebar's Tools and its scrolling, tooltips, and the wheel in
// Settings (included by main.rs).

/// What a tooltip is about: the button and the window it is in.
type TipFor = (WindowId, Ui);

/// The Ringmaster screen that runs in a pane (`ring schedules`): from its
/// terminal's command, else the command line its shell runs now.
fn pane_tool(p: &Pane, infos: &[daemon::proto::Info]) -> Option<&'static str> {
    let started = p
        .pty
        .core_id()
        .and_then(|t| infos.iter().find(|i| i.id == t));
    let started = started.and_then(|i| tools::program(&i.command));
    started.or_else(|| p.command.as_ref().and_then(|_| tools::program(&p.ran)))
}

/// What a button without words of its own does, and the action whose key
/// goes with it. None: it says so itself, or isn't a button.
fn tip_words(ui: &Ui, floats: bool, zoomed: bool) -> Option<(&'static str, Option<Action>)> {
    use chrome::{FilesAction as F, FindHit};
    use engine::layout::Direction;
    use sidebar::Click;
    let own = |words, action: &Action| Some((words, Some(action.clone())));
    let just = |words| Some((words, None));
    match ui {
        Ui::Act(a) | Ui::PaneAct(_, a) => match a {
            Action::GotoPicker => own("Go To", a),
            Action::Settings(s) if s.is_empty() => own("Settings", a),
            Action::ReviewChanges(_) => own("Review Changes", a),
            Action::GitCommit => own("Commit What Is Staged", a),
            Action::DraftCommit => own("Draft a Commit Message With an Agent", a),
            Action::GitSync(gitreview::Sync::Pull) => own("Pull", a),
            Action::GitSync(gitreview::Sync::Push) => own("Push", a),
            Action::ProjectSearch(false) => own("Find a File in the Project", a),
            Action::Resources(_) => own("Resources", a),
            Action::NewSplit(Direction::Right) => own("Split Right", a),
            Action::NewSplit(Direction::Down) => own("Split Down", a),
            Action::ToggleFloatingPane if floats => own("Put Back Into the Grid", a),
            Action::ToggleFloatingPane => own("Float", a),
            Action::ToggleSplitZoom if zoomed => own("Show All Panes", a),
            Action::ToggleSplitZoom => own("Fill the Tab With This Pane", a),
            Action::CloseSurface => own("Close", a),
            Action::TogglePanel(k) if k == "files" => own("Show or Hide Files", a),
            Action::TogglePanel(k) if k == "changes" => own("Show or Hide Changes", a),
            _ => None,
        },
        Ui::PaneMenu(_) => just("More for This Pane"),
        Ui::GitMenu => just("More Git Commands"),
        Ui::NewMenu => own("New Terminal, Agent or Space", &Action::NewMenu),
        Ui::Tab(TabHit::New) => own("New Tab", &Action::NewTab),
        Ui::Tab(TabHit::Close(_)) => just("Close Tab"),
        Ui::Find(_, FindHit::Older) => own("Older Match", &Action::NavigateSearch(true)),
        Ui::Find(_, FindHit::Newer) => own("Newer Match", &Action::NavigateSearch(false)),
        Ui::Find(_, FindHit::Close) => just("Close"),
        Ui::Side(click) => match click {
            Click::NewSpace => own("New or Saved Space", &Action::SpaceMenu),
            Click::NewAgent => own("Start an Agent", &Action::NewMenu),
            Click::AddMachine => own("Add SSH Machine", &Action::AddMachine),
            Click::NewTabIn(_) => just("New Terminal Here"),
            Click::CloseSpace(_) => just("Close Space"),
            Click::CloseTab(_) => just("Close Tab"),
            Click::ClosePane(..) => just("Close Pane"),
            Click::StopTerminal(_) => just("Stop"),
            Click::ToggleSpace(_) => just("Show or Hide Its Terminals"),
            Click::ToggleTab(_) => just("Show or Hide Its Panes"),
            _ => None,
        },
        Ui::Files(f) => match f {
            F::Back => just("Back"),
            F::Forward => just("Forward"),
            F::Up => just("Enclosing Folder"),
            F::Home => just("The Space's Folder"),
            F::Filter => just("Find a File in This Folder"),
            F::SearchText => just("Find Text in This Folder"),
            F::Hidden => just("Show or Hide Hidden Files"),
            F::Refresh => just("Read the Folder Again"),
            F::NewFile => just("New File"),
            F::NewFolder => just("New Folder"),
            F::Rename => just("Rename"),
            F::CopyPath => just("Copy Path"),
            _ => None,
        },
        _ => None,
    }
}

impl App {
    /// A key as it is shown beside what it does.
    fn key_words(&self, action: &Action) -> String {
        let keys = self.user.keybinds.triggers_for(action);
        keys.first().map(menu::trigger_label).unwrap_or_default()
    }

    /// The sidebar's Tools section.
    fn tool_rows(&self) -> Vec<sidebar::Row<Spot, PaneId>> {
        let setting = &self.user.config.sidebar_tools;
        sidebar::tools(setting, self.ui.tools_folded, &|a| self.key_words(a))
    }

    fn toggle_tools(&mut self) {
        self.ui.tools_folded = !self.ui.tools_folded;
        self.save_ui();
        self.redraw_all();
    }

    /// The right-click menu of a tool or their heading. False: neither is
    /// under the mouse.
    fn tools_menu(&mut self) -> bool {
        let tool = match self.ui_hit() {
            Some((_, Ui::Side(sidebar::Click::ToggleTools))) => None,
            Some((_, Ui::Side(sidebar::Click::Act(a)))) => match tools::by_action(&a) {
                Some(t) => Some(t),
                None => return false,
            },
            _ => return false,
        };
        let Some(window) = win_ref!(self).map(|w| w.window.clone()) else {
            return false;
        };
        let setting = &self.user.config.sidebar_tools;
        let (menu, commands) = menu::tools_menu(&self.user.keybinds, setting, tool);
        self.context_commands = commands;
        menu::show_context_menu(&menu, &window);
        true
    }

    /// Settings at the switches of the Tools.
    fn customize_tools(&mut self) {
        let at = settings::tools_at(&self.settings_sections());
        let (Some((section, first)), Some(w)) = (at, win!(self)) else {
            return;
        };
        w.shortcuts = shortcuts::Page::default();
        w.settings = Some((section, first));
        w.settings_top = first;
        w.palette = None;
        w.popup = None;
        w.window.request_redraw();
    }

    /// `ring schedules`: agents that get a prompt at a time; `new`: at the
    /// form of a new one, in a tab of its own (one that is open may have
    /// something half written).
    fn schedules(&mut self, new: bool) {
        let argv = |more: &[&str]| -> Vec<String> {
            let words = ["ring", "schedules"].iter().chain(more);
            words.map(|w| w.to_string()).collect()
        };
        let here = self.space_folder();
        let here = here.unwrap_or_else(|| self.user.config.start_dir());
        if new {
            let argv = argv(&[schedules::NEW]);
            return self.start_tool(argv, "New Schedule".into(), here);
        }
        match self.open_already(&argv(&[schedules::NEW]), &here) {
            Some(open) => self.show_pane(open),
            None => self.open_tool(argv(&[]), "Schedules".into(), here),
        }
    }

    /// The row to bring into view with this picture: what is in front now
    /// and wasn't in the last one, or the agent a key went to.
    fn side_row_to_show(&mut self, wid: WindowId, rows: &[sidebar::Row<Spot, PaneId>]) {
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        let current = sidebar::current(rows);
        let click = current.and_then(|i| rows[i].click.clone());
        let agent = w.side_agent.take().and_then(|p| {
            let at = |r: &sidebar::Row<Spot, PaneId>| {
                r.kind == sidebar::Kind::Agent
                    && matches!(r.click, Some(sidebar::Click::Pane(_, id)) if id == p)
            };
            rows.iter().position(at)
        });
        if click != w.side_current {
            w.side_current = click;
            w.side_scroll
                .show(current, w.side_clicked.map(|t| t.elapsed()));
        }
        w.side_scroll.to = agent.or(w.side_scroll.to);
    }

    /// The wheel over the sidebar. False: it is somewhere else.
    fn sidebar_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let over = matches!(
            self.ui_hit(),
            Some((_, Ui::Side(_) | Ui::Grip(dock::Block::Sidebar)))
        );
        let Some(w) = win!(self).filter(|_| over) else {
            return false;
        };
        let by = match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y) * 3.0 * w.renderer.ui_h as f64,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        if w.side_scroll.roll(-by) {
            w.window.request_redraw();
        }
        true
    }

    /// The wheel over a list of settings that doesn't fit.
    fn settings_wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let Some(section) = win_ref!(self).and_then(|w| w.settings).map(|(s, _)| s) else {
            return false;
        };
        let total = self
            .settings_sections()
            .get(section)
            .map_or(0, |s| s.items.len());
        let Some(w) = win!(self) else { return false };
        let row = w.renderer.ui_h as f64 * 2.5;
        self.scroll_pixels += match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y) * row,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        let lines = (self.scroll_pixels / row).trunc();
        self.scroll_pixels -= lines * row;
        // A section with a page of its own (Themes) has no such rows.
        if let Some((_, selected)) = w.settings.as_mut().filter(|_| total > 0 && lines != 0.0) {
            let at = (w.settings_top, *selected);
            let at = settings::wheel(at, w.settings_fit, total, -(lines as isize));
            (w.settings_top, *selected) = at;
            w.window.request_redraw();
        }
        true
    }

    // ---- tooltips ----

    /// The mouse moved: over another button, or off one.
    fn tip_moved(&mut self) {
        let held = self.sidebar_drag
            || self.ui_drag.is_some()
            || self.split_drag.is_some()
            || self.drag.is_some()
            || self.mouse_held.is_some()
            || self.chat_drag.is_some();
        let on = self.ui_hit().filter(|_| !held).map(|(_, ui)| ui);
        let on = on.filter(|ui| tip_words(ui, false, false).is_some());
        let on = self.active.zip(on);
        if self.tip.moved(on, Instant::now()) {
            self.redraw_all();
        }
    }

    /// Whatever else the person does ends it.
    fn tip_event(&mut self, event: &WindowEvent) {
        let gone = match event {
            WindowEvent::MouseInput { .. }
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::MouseWheel { .. } => self.tip.used(),
            WindowEvent::CursorLeft { .. }
            | WindowEvent::Focused(false)
            | WindowEvent::Occluded(true) => self.tip.left(),
            _ => false,
        };
        if gone {
            self.redraw_all();
        }
    }

    /// Shows the one that waited long enough; when to look again.
    fn tip_tick(&mut self, now: Instant) -> Option<Instant> {
        if self.tip.ripe(now) {
            self.redraw_all();
        }
        self.tip.due()
    }

    /// The words and keys of the tooltip that shows in this window.
    fn tip_now(&self, wid: WindowId) -> Option<(Ui, &'static str, String)> {
        let (_, ui) = self.tip.shown().filter(|(w, _)| *w == wid)?;
        let w = self.wins.get(&wid)?;
        let floats = matches!(ui, Ui::PaneAct(id, _) if w.layout.is_floating(*id));
        let (words, action) = tip_words(ui, floats, w.zoomed)?;
        let keys = action.map(|a| self.key_words(&a)).unwrap_or_default();
        Some((ui.clone(), words, keys))
    }
}

/// Draws it over everything, while its button is still what is under the
/// mouse (a menu may have opened over it).
fn draw_tip(p: &mut chrome::Painter<'_, '_, Ui>, hits: &[(Rect, Ui)], tip: &(Ui, &str, String)) {
    let Some((x, y)) = p.hover else { return };
    let top = hits.iter().rev().find(|(r, _)| r.contains(x, y));
    let Some((at, _)) = top.filter(|(_, ui)| *ui == tip.0) else {
        return;
    };
    if p.glass {
        p.frame.set_layer(2);
    }
    let window = p.whole();
    chrome::tooltip(p, window, *at, tip.1, &tip.2);
}

#[cfg(test)]
mod tools_tests {
    use super::*;

    #[test]
    fn icon_buttons_say_what_they_do() {
        let say = |ui: Ui| tip_words(&ui, false, false).map(|(w, _)| w);
        let split = Action::NewSplit(engine::layout::Direction::Right);
        assert_eq!(say(Ui::PaneAct(1, split.clone())), Some("Split Right"));
        let (_, key) = tip_words(&Ui::PaneAct(1, split.clone()), false, false).unwrap();
        assert_eq!(key, Some(split));
        let list = |k| Ui::Act(Action::TogglePanel(panels_kind_name(k)));
        assert_eq!(say(list(panels::Kind::Files)), Some("Show or Hide Files"));
        assert_eq!(
            say(list(panels::Kind::Changes)),
            Some("Show or Hide Changes")
        );
        assert_eq!(say(Ui::NewMenu), Some("New Terminal, Agent or Space"));
        let zoom = Ui::PaneAct(1, Action::ToggleSplitZoom);
        assert_ne!(
            tip_words(&zoom, false, true),
            tip_words(&zoom, false, false)
        );
        let float = Ui::PaneAct(1, Action::ToggleFloatingPane);
        assert_ne!(
            tip_words(&float, true, false),
            tip_words(&float, false, false)
        );
        // Rows and buttons with words of their own.
        for ui in [
            Ui::None,
            Ui::Act(Action::NewTab),
            Ui::Side(sidebar::Click::Act(Action::Schedules)),
            Ui::PaletteRow(1),
        ] {
            assert_eq!(say(ui.clone()), None, "{ui:?}");
        }
    }
}
