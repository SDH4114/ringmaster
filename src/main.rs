//! Silk: a terminal for macOS. This file is the glue between the window
//! (winit), the core (`engine`) and the user layer (`config`).

mod backend;
mod config;
mod daemon;
mod engine;
mod macos;
mod menu;
mod palette;
mod present;
mod session;
mod sidebar;

/// The window events and actions currently apply to.
macro_rules! win {
    ($s:ident) => {
        $s.active.and_then(|id| $s.wins.get_mut(&id))
    };
}
macro_rules! win_ref {
    ($s:ident) => {
        $s.active.and_then(|id| $s.wins.get(&id))
    };
}

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;

use backend::Backend;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState};
use winit::platform::macos::{EventLoopBuilderExtMacOS, WindowAttributesExtMacOS};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId, WindowLevel};

use config::UserLayer;
use engine::action::{Action, CloseTabMode, SplitTarget, TabTarget, WriteMode, WriteWhat};
use engine::grid::{MouseMode, Point, Request, Selection, Term};
use engine::input::{self, KeyInput, MouseAction, mouse_button};
use engine::layout::{Layout, PaneId, Rect, Tree};
use engine::parser::Parser;
use engine::pty::Pty;
use engine::render::{self, DrawOptions, Frame, Renderer};
use engine::search::{self, Span};
use engine::shell::{self, ShellOptions};

/// Wait this long after the last window resize before resizing the grids.
/// During live resizing (and the full-screen animation) the size changes
/// many times a second; resizing the shell each time makes it redraw its
/// prompt for a width that is already gone, which leaves copies behind.
const RESIZE_SETTLE: Duration = Duration::from_millis(60);
/// Half a cursor blink period.
const BLINK: Duration = Duration::from_millis(600);
/// Max time between clicks of a double/triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);

enum UserEvent {
    PtyOutput(PaneId, Vec<u8>),
    PtyExited(PaneId),
    /// A core terminal changed size (in order with its output).
    CoreResize(PaneId, usize, usize),
    /// A menu item was chosen (menu bar or right-click menu).
    Menu(muda::MenuId),
    /// "Change … Title" finished for this pane (or its window, if the
    /// flag is set). None = back to the automatic title.
    SetTitle(PaneId, bool, Option<String>),
    /// A `global:` hotkey was pressed (index into `App.global_actions`).
    GlobalKey(u32),
    /// The user said "Close" in the "a program is running" dialog.
    ConfirmClose(WindowId, Action),
    /// "Rename Space…" finished for the space of this window.
    SetSpaceName(WindowId, Option<String>),
    /// A lifecycle event from the core (status, title, created...).
    Core(serde_json::Value),
    /// The connection to the core closed.
    CoreGone,
}

/// One shell: terminal state + parser + process.
struct Pane {
    term: Term,
    parser: Parser,
    pty: Backend,
    /// Keyboard and paste input is ignored (output still shows).
    read_only: bool,
    /// Title set from the menu; wins over the shell's title.
    title_override: Option<String>,
    /// Open search bar, if any.
    search: Option<Search>,
    /// What the program reported about itself (OSC 7501), if anything.
    status: Option<engine::status::Report>,
    /// A `done` the user has looked at (no badge any more).
    status_seen: bool,
    /// Name or command of a core terminal, for when it sets no title.
    label: Option<String>,
    /// Copy mode (vi keys over the scrollback), when on.
    copy: Option<engine::copymode::CopyMode>,
}

/// Search in a pane's scrollback (Ghostty's start_search & co).
struct Search {
    query: String,
    matches: Vec<Span>,
    current: Option<Span>,
    /// Matches must be found again (new query or new output).
    dirty: bool,
    /// The query changed: select the match nearest the bottom.
    reselect: bool,
}

impl Search {
    fn new(query: String) -> Search {
        Search {
            query,
            matches: Vec::new(),
            current: None,
            dirty: true,
            reselect: true,
        }
    }

    fn set_query(&mut self, query: String) {
        self.query = query;
        self.dirty = true;
        self.reselect = true;
    }

    fn refresh(&mut self, term: &mut Term) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.matches = search::find_all(term, &self.query);
        let still_there = self.current.filter(|c| self.matches.contains(c));
        if self.reselect || still_there.is_none() {
            self.reselect = false;
            let bottom = term.view_to_line(term.rows() - 1);
            self.current = self
                .matches
                .iter()
                .rev()
                .find(|m| m.start.line <= bottom)
                .or(self.matches.first())
                .copied();
            if let Some(m) = self.current {
                term.reveal_line(m.start.line);
            }
        }
    }

    /// `older`: toward the top of the scrollback.
    fn navigate(&mut self, term: &mut Term, older: bool) -> bool {
        self.refresh(term);
        let n = self.matches.len();
        if n == 0 {
            return false;
        }
        let i = self
            .current
            .and_then(|c| self.matches.iter().position(|m| *m == c));
        let next = match i {
            None => n - 1,
            Some(i) if older => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        let m = self.matches[next];
        self.current = Some(m);
        term.reveal_line(m.start.line);
        true
    }

    fn label(&self) -> String {
        let pos = self
            .current
            .and_then(|c| self.matches.iter().position(|m| *m == c))
            .map_or(0, |i| i + 1);
        format!("{}   {pos}/{}", self.query, self.matches.len())
    }
}

enum KeyOutcome {
    /// Part of a key sequence: wait for more.
    Pending,
    Binding(engine::keybind::Binding),
    Nothing,
}

fn is_modifier_key(key: &Key) -> bool {
    use winit::keyboard::NamedKey;
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::CapsLock
                | NamedKey::Fn
        )
    )
}

/// Tells the app in `p` whether it has focus (mode 1004).
fn send_focus(p: &mut Pane, on: bool) {
    if p.term.focus_events {
        p.pty.write(if on { b"\x1b[I" } else { b"\x1b[O" });
    }
}

impl Pane {
    fn title(&self) -> String {
        let base = self.title_override.as_deref().unwrap_or(&self.term.title);
        let base = match (base.is_empty(), &self.label) {
            (true, Some(label)) => label.as_str(),
            (true, None) => "Silk",
            (false, _) => base,
        };
        if self.read_only {
            format!("{base} (read-only)")
        } else {
            base.to_string()
        }
    }

    /// Agent state worth showing: (urgency, symbol, words). Higher
    /// urgency wins when a tab has several agents.
    fn badge(&self) -> Option<(u8, &'static str, String)> {
        let s = self.status.as_ref()?;
        let what = if s.app.is_empty() {
            "agent"
        } else {
            s.app.as_str()
        };
        match s.state.as_str() {
            "blocked" => {
                let why = s.kind.as_deref().unwrap_or("needs you");
                Some((4, "●", format!("{what}: {why}")))
            }
            "error" => Some((3, "✕", format!("{what}: error"))),
            "done" if !self.status_seen => Some((2, "✓", format!("{what}: done"))),
            "working" => {
                let pct = s.progress.map(|p| format!(" {p}%")).unwrap_or_default();
                Some((1, "◌", format!("{what}: working{pct}")))
            }
            _ => None,
        }
    }
}

/// The window and everything in it.
struct Win {
    window: Rc<Window>,
    presenter: present::Presenter,
    /// The frame being drawn (0x00RRGGBB).
    pixels: Vec<u32>,
    renderer: Renderer,
    layout: Layout,
    panes: HashMap<PaneId, Pane>,
    focused: PaneId,
    zoomed: bool,
    /// This window is the key window (gets keyboard input).
    has_focus: bool,
    /// AppKit identity, to find our window among native tabs.
    ns_id: usize,
    on_top: bool,
    /// Tab/window title set by the user; wins over the pane's title.
    title_override: Option<String>,
    /// Closed by the user but kept (hidden) for Undo until then.
    closed_until: Option<Instant>,
    /// A tab of the same group, to rejoin on Undo.
    tab_host: Option<WindowId>,
    /// Open command palette.
    palette: Option<palette::Palette>,
    /// Terminal inspector shown over the focused pane.
    inspector: bool,
    /// Sidebar width in columns; 0 = hidden.
    sidebar_cols: usize,
    /// Name the user gave this space (its tab group); None = folder name.
    space_name: Option<String>,
}

impl Win {
    /// Where panes go: the window minus the sidebar.
    fn area(&self) -> Rect {
        let size = self.window.inner_size();
        let side = self.sidebar_px().min(size.width as usize / 2);
        Rect {
            x: side,
            y: 0,
            w: (size.width as usize).saturating_sub(side),
            h: size.height as usize,
        }
    }

    fn sidebar_px(&self) -> usize {
        if self.sidebar_cols == 0 {
            return 0;
        }
        self.sidebar_cols * self.renderer.cell_w
            + self.renderer.padding_px().max(self.renderer.cell_w / 2)
    }

    fn sidebar_rect(&self) -> Option<Rect> {
        let size = self.window.inner_size();
        let area = self.area();
        (area.x > 0).then_some(Rect {
            x: 0,
            y: 0,
            w: area.x,
            h: size.height as usize,
        })
    }

    /// Visible panes and where they are drawn.
    fn rects(&self) -> Vec<(PaneId, Rect)> {
        if self.zoomed {
            vec![(self.focused, self.area())]
        } else {
            self.layout.rects(self.area())
        }
    }

    fn pane_at(&self, x: f64, y: f64) -> Option<(PaneId, Rect)> {
        self.rects().into_iter().find(|(_, r)| r.contains(x, y))
    }

    fn rect_of(&self, id: PaneId) -> Option<Rect> {
        self.rects()
            .into_iter()
            .find(|(p, _)| *p == id)
            .map(|(_, r)| r)
    }

    /// Fits every pane's grid (and its shell's size) to its rectangle.
    fn relayout(&mut self) {
        self.layout.divider = self.renderer.scale().round().max(1.0) as usize;
        for (id, rect) in self.rects() {
            let (cols, rows) = self.renderer.grid_size(rect.w, rect.h);
            let cell = (self.renderer.cell_w, self.renderer.cell_h);
            if let Some(p) = self.panes.get_mut(&id) {
                p.term.cell_px = cell;
            }
            if let Some(p) = self.panes.get_mut(&id)
                && (cols, rows) != (p.term.cols(), p.term.rows())
            {
                // A core terminal's copy resizes when the core says so
                // (UserEvent::CoreResize), in order with its output.
                if p.pty.answers_queries() {
                    p.term.resize(cols, rows);
                }
                p.pty.resize(
                    cols as u16,
                    rows as u16,
                    self.renderer.cell_w as u16,
                    self.renderer.cell_h as u16,
                );
            }
        }
        self.window.request_redraw();
    }

    /// Moves keyboard focus to pane `id` (reports focus to both apps).
    fn set_focus(&mut self, id: PaneId) {
        if id == self.focused {
            return;
        }
        if let Some(p) = self.panes.get_mut(&self.focused) {
            send_focus(p, false);
        }
        self.focused = id;
        if let Some(p) = self.panes.get_mut(&id) {
            send_focus(p, true);
        }
        self.update_title();
        if self.has_focus {
            self.mark_seen(id);
        }
    }

    fn focused_pane(&mut self) -> Option<&mut Pane> {
        self.panes.get_mut(&self.focused)
    }

    fn title(&self) -> String {
        let base = match &self.title_override {
            Some(t) => t.clone(),
            None => self
                .panes
                .get(&self.focused)
                .map(Pane::title)
                .unwrap_or_else(|| "Silk".into()),
        };
        // The tab shows its most urgent agent, so a blocked one is
        // visible from any other tab.
        match self
            .panes
            .values()
            .filter_map(Pane::badge)
            .max_by_key(|b| b.0)
        {
            Some((_, symbol, _)) => format!("{symbol} {base}"),
            None => base,
        }
    }

    /// The user is looking at pane `id`: its `done` badge goes away.
    fn mark_seen(&mut self, id: PaneId) {
        if let Some(p) = self.panes.get_mut(&id)
            && p.status.as_ref().is_some_and(|s| s.state == "done")
            && !p.status_seen
        {
            p.status_seen = true;
            self.update_title();
            self.window.request_redraw();
        }
    }

    fn update_title(&self) {
        self.window.set_title(&self.title());
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Undoable {
    Window(WindowId),
    Pane(PaneId),
}

/// A pane closed by the user, still running, waiting for Undo.
struct Stashed {
    pane: Pane,
    win: WindowId,
    /// The window's layout just before the close.
    layout: Layout,
    until: Instant,
}

#[derive(Clone, Copy)]
struct Click {
    at: Instant,
    pane: PaneId,
    cell: (usize, usize),
    count: u8,
}

struct App {
    proxy: EventLoopProxy<UserEvent>,
    /// Connection to the Silk core (opened on first use).
    core: Option<Arc<daemon::Client>>,
    core_routes: backend::CoreRoutes,
    /// Every core terminal, for the sidebar (refreshed on core events).
    core_infos: Vec<daemon::proto::Info>,
    /// When to ask the core for a fresh list.
    core_refresh_at: Option<Instant>,
    /// Sidebar row under the mouse, and what each row of each window's
    /// sidebar does when clicked.
    sidebar_hover: Option<usize>,
    /// Dragging the sidebar's edge, or a split divider (its index).
    sidebar_drag: bool,
    split_drag: Option<usize>,
    /// The resize cursor shown over an edge or divider, if any.
    resize_cursor: Option<CursorIcon>,
    sidebar_clicks: HashMap<WindowId, Vec<Option<sidebar::Click<WindowId, PaneId>>>>,
    /// The core terminal the next `open_window` shows (session restore).
    attach_next: Option<String>,
    user: UserLayer,
    wins: HashMap<WindowId, Win>,
    /// Window the current event or action is for.
    active: Option<WindowId>,
    /// Last window that had keyboard focus (target of menu commands).
    key_win: Option<WindowId>,
    next_id: PaneId,
    modifiers: ModifiersState,
    mouse: PhysicalPosition<f64>,
    /// Left-button drag in progress: pane and selection anchor.
    drag: Option<(PaneId, Point)>,
    last_click: Option<Click>,
    /// Sub-line remainder of trackpad scrolling, in pixels.
    scroll_pixels: f64,
    resize_deadline: Option<Instant>,
    /// Blinking cursor is in its hidden phase; next toggle time.
    blink_off: bool,
    blink_at: Instant,
    menu_bar: Option<menu::MenuBar>,
    /// Commands of the right-click menu that is (or was last) open.
    context_commands: HashMap<muda::MenuId, menu::Command>,
    secure_input: bool,
    /// Closed things Undo can bring back (most recent last), and what
    /// Undo brought back (for Redo).
    undo: Vec<Undoable>,
    redo: Vec<Undoable>,
    /// Panes closed by the user, kept alive for Undo.
    stash: HashMap<PaneId, Stashed>,
    /// The quick terminal's window, once created.
    quick: Option<WindowId>,
    /// Running the close the user already confirmed (no second question).
    confirmed: bool,
    /// toggle_background_opacity: show the window opaque for now.
    opaque_override: bool,
    /// Actions of the registered `global:` hotkeys.
    global_actions: Vec<Action>,
    /// Recent key presses for the inspector.
    key_log: std::collections::VecDeque<String>,
    /// Keys of a key sequence typed so far (`ctrl+a>n`), and the bytes
    /// they would have sent.
    pending_keys: Vec<engine::keybind::Trigger>,
    pending_bytes: Vec<u8>,
    /// Active key tables, innermost last; true = one-shot.
    key_tables: Vec<(String, bool)>,
    /// Command palette entries (built once).
    palette_entries: Vec<(String, Action)>,
    /// Last text selected with the mouse (paste_from_selection).
    selection_clip: Option<String>,
    /// Link under the mouse while Cmd is held: pane, where, URL.
    hover_link: Option<(PaneId, Span, String)>,
    /// Button an app is receiving mouse reports for (press → release).
    mouse_held: Option<u8>,
    /// Last cell reported for motion, to send each cell once.
    last_motion: Option<(usize, usize)>,
    /// Theme picked from the View menu (this session only).
    theme_name: String,
}

impl App {
    fn new(proxy: EventLoopProxy<UserEvent>) -> App {
        App {
            proxy,
            user: UserLayer::load(),
            wins: HashMap::new(),
            active: None,
            key_win: None,
            next_id: 1,
            core: None,
            core_routes: Default::default(),
            core_infos: Vec::new(),
            core_refresh_at: None,
            sidebar_hover: None,
            sidebar_drag: false,
            split_drag: None,
            resize_cursor: None,
            sidebar_clicks: HashMap::new(),
            attach_next: None,
            modifiers: ModifiersState::empty(),
            mouse: PhysicalPosition::new(0.0, 0.0),
            drag: None,
            last_click: None,
            scroll_pixels: 0.0,
            resize_deadline: None,
            blink_off: false,
            blink_at: Instant::now(),
            menu_bar: None,
            context_commands: HashMap::new(),
            secure_input: false,
            hover_link: None,
            selection_clip: None,
            undo: Vec::new(),
            redo: Vec::new(),
            stash: HashMap::new(),
            quick: None,
            global_actions: Vec::new(),
            opaque_override: false,
            confirmed: false,
            pending_keys: Vec::new(),
            key_log: std::collections::VecDeque::new(),
            pending_bytes: Vec::new(),
            key_tables: Vec::new(),
            palette_entries: palette::with_plugins(),
            mouse_held: None,
            last_motion: None,
            theme_name: String::new(),
        }
    }

    /// Starts a shell in `cwd` and wires its output into the event loop.
    fn spawn_pane(
        &mut self,
        cols: usize,
        rows: usize,
        cwd: PathBuf,
    ) -> Result<(PaneId, Pane), String> {
        self.open_pane(cols, rows, cwd, None)
    }

    /// A pane for a new shell, or (with `existing`) for a terminal that
    /// already runs in the core. With `core = true` shells run in the core,
    /// so they survive the window; if the core can't be reached, locally.
    fn open_pane(
        &mut self,
        cols: usize,
        rows: usize,
        cwd: PathBuf,
        existing: Option<String>,
    ) -> Result<(PaneId, Pane), String> {
        let cfg = &self.user.config;
        let spec = shell::build(
            &ShellOptions {
                shell: &cfg.shell,
                login: cfg.shell_login,
                prompt: &cfg.prompt,
                right_prompt: &cfg.right_prompt,
                integration: cfg.shell_integration,
                cwd,
            },
            &shell::integration_dir(),
        );
        let id = self.next_id;
        self.next_id += 1;
        if self.user.config.core || existing.is_some() {
            match self.core_pane(id, cols, rows, spec.clone(), existing.clone()) {
                Ok(pane) => return Ok((id, pane)),
                Err(e) if existing.is_some() => return Err(e),
                Err(e) => eprintln!("silk: core: {e}; starting the shell in this window"),
            }
        }
        let cfg = &self.user.config;
        let pty = Pty::spawn(&spec, cols as u16, rows as u16).map_err(|e| format!("pty: {e}"))?;
        let data = self.proxy.clone();
        let exit = self.proxy.clone();
        pty.spawn_reader(
            move |bytes| {
                let _ = data.send_event(UserEvent::PtyOutput(id, bytes));
            },
            move || {
                let _ = exit.send_event(UserEvent::PtyExited(id));
            },
        )
        .map_err(|e| format!("pty reader: {e}"))?;
        let pane = Pane {
            term: Term::new(cols, rows, cfg.scrollback_lines),
            parser: Parser::new(),
            pty: Backend::Local(pty),
            read_only: false,
            title_override: None,
            search: None,
            status: None,
            status_seen: false,
            copy: None,
            label: None,
        };
        Ok((id, pane))
    }

    /// Reattaches core terminal `attach` if it still runs, else a new
    /// shell in `cwd`.
    fn pane_or_shell(
        &mut self,
        cols: usize,
        rows: usize,
        cwd: PathBuf,
        attach: Option<String>,
    ) -> Result<(PaneId, Pane), String> {
        if attach.is_some() {
            match self.open_pane(cols, rows, cwd.clone(), attach) {
                Ok(p) => return Ok(p),
                Err(e) => eprintln!("silk: reattach: {e}; starting a new shell"),
            }
        }
        self.spawn_pane(cols, rows, cwd)
    }

    /// The connection to the core, opened (and the core started) on first
    /// use. Its output reaches panes through `core_routes`.
    fn core_client(&mut self) -> Result<Arc<daemon::Client>, String> {
        if let Some(c) = &self.core {
            return Ok(c.clone());
        }
        let stream = daemon::connect()?;
        let proxy = self.proxy.clone();
        let routes = self.core_routes.clone();
        let client = daemon::Client::open(stream, move |ev| {
            let Some(ev) = ev else {
                let _ = proxy.send_event(UserEvent::CoreGone);
                return;
            };
            let pane_of = |t: &str| routes.lock().ok().and_then(|r| r.get(t).copied());
            if let Some((t, bytes)) = daemon::data_event(&ev) {
                if let Some(pane) = pane_of(t) {
                    let _ = proxy.send_event(UserEvent::PtyOutput(pane, bytes));
                }
                return;
            }
            if ev["ev"] == "resize"
                && let Some(pane) = ev["t"].as_str().and_then(pane_of)
            {
                let n = |k: &str| ev[k].as_u64().unwrap_or(1) as usize;
                let _ = proxy.send_event(UserEvent::CoreResize(pane, n("cols"), n("rows")));
                return;
            }
            if ev["ev"] == "exit"
                && let Some(pane) = ev["t"].as_str().and_then(pane_of)
            {
                let _ = proxy.send_event(UserEvent::PtyExited(pane));
            }
            let _ = proxy.send_event(UserEvent::Core(ev));
        })?;
        let client = Arc::new(client);
        // Lifecycle events keep the sidebar current.
        drop(client.request(daemon::proto::Op::Events));
        self.core = Some(client.clone());
        self.core_refresh_at = Some(Instant::now());
        Ok(client)
    }

    fn core_pane(
        &mut self,
        pane: PaneId,
        cols: usize,
        rows: usize,
        spec: shell::SpawnSpec,
        existing: Option<String>,
    ) -> Result<Pane, String> {
        use daemon::proto::{Display, Op, Run};
        let client = self.core_client()?;
        let fail = |e: daemon::proto::ErrorBody| e.message;
        let existing_was_some = existing.is_some();
        let t = match existing {
            Some(t) => t,
            None => {
                let cwd = spec.cwd.to_string_lossy().into_owned();
                let v = client
                    .call(Op::Run(Run {
                        spec: Some(spec),
                        cwd: Some(cwd),
                        cols: Some(cols as u16),
                        rows: Some(rows as u16),
                        parent: None,
                        window: true,
                        notify: false,
                        ..Run::default()
                    }))
                    .map_err(fail)?;
                v["id"]
                    .as_str()
                    .ok_or("the core gave no terminal id")?
                    .to_string()
            }
        };
        if let Ok(mut r) = self.core_routes.lock() {
            r.insert(t.clone(), pane);
        }
        let theme = &self.user.theme;
        // A running terminal keeps its size until the window lays out, so
        // its program redraws once, not twice.
        let reattach = existing_was_some;
        let (acols, arows) = if reattach {
            (0, 0)
        } else {
            (cols as u16, rows as u16)
        };
        let attached = client.call(Op::Attach {
            t: t.clone(),
            cols: acols,
            rows: arows,
            display: Some(Display {
                fg: theme.foreground,
                bg: theme.background,
                cursor: theme.cursor,
                cell_w: 0,
                cell_h: 0,
            }),
        });
        let v = match attached {
            Ok(v) => v,
            Err(e) => {
                if let Ok(mut r) = self.core_routes.lock() {
                    r.remove(&t);
                }
                return Err(e.message);
            }
        };
        if v["info"]["state"] == "finished" {
            if let Ok(mut r) = self.core_routes.lock() {
                r.remove(&t);
            }
            return Err(format!("{t} has exited"));
        }
        // The snapshot is drawn at the terminal's own size, then fitted.
        let size = |k: &str, ours: usize| v["info"][k].as_u64().map_or(ours, |n| n as usize);
        let mut term = Term::new(
            size("cols", cols),
            size("rows", rows),
            self.user.config.scrollback_lines,
        );
        let mut parser = Parser::new();
        if let Some(snap) = v["snapshot"].as_str().and_then(engine::grid::base64_decode) {
            parser.advance(&mut term, &snap);
            // Replies to queries in the snapshot were the core's to give.
            term.responses.clear();
            term.requests.clear();
        }

        Ok(Pane {
            term,
            parser,
            pty: Backend::Core(backend::CoreTerm {
                id: t,
                client,
                pid: v["info"]["pid"].as_i64().unwrap_or(0) as i32,
                keep: std::cell::Cell::new(false),
                routes: self.core_routes.clone(),
            }),
            read_only: false,
            title_override: None,
            search: None,
            status: serde_json::from_value(v["info"]["status"].clone())
                .ok()
                .flatten(),
            status_seen: false,
            copy: None,
            label: v["info"]["name"]
                .as_str()
                .or(v["info"]["command"].as_str())
                .map(String::from),
        })
    }

    /// Opens a window with one shell in `cwd`. With `tab_of`, the window
    /// becomes a native tab next to that window.
    fn open_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        cwd: PathBuf,
        tab_of: Option<WindowId>,
        quick: Option<(LogicalPosition<f64>, LogicalSize<f64>)>,
    ) -> Result<WindowId, String> {
        let cfg = self.user.config.clone();

        // Size the window from the cell size at scale 1 (logical pixels).
        let probe = make_renderer(&cfg, 1.0)?;
        let pad = probe.padding_px() * 2;
        let logical = LogicalSize::new(
            (cfg.columns as usize * probe.cell_w + pad) as f64,
            (cfg.rows as usize * probe.cell_h + pad) as f64,
        );
        let mut attrs = Window::default_attributes()
            .with_title("Silk")
            .with_inner_size(logical)
            .with_min_inner_size(LogicalSize::new(200.0, 100.0))
            .with_tabbing_identifier("silk");
        if let Some((pos, size)) = quick {
            // Quick terminal: borderless, on top, across the top of a screen.
            attrs = attrs
                .with_inner_size(size)
                .with_position(pos)
                .with_decorations(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_tabbing_identifier("silk-quick");
        }
        let window = Rc::new(event_loop.create_window(attrs).map_err(|e| e.to_string())?);

        let renderer = make_renderer(&cfg, window.scale_factor() as f32)?;
        // The scale-1 estimate rounds cells differently than Retina does;
        // now that the real cell size is known, ask for an exact fit.
        let pad = renderer.padding_px() * 2;
        if quick.is_none() {
            let _ = window.request_inner_size(PhysicalSize::new(
                (cfg.columns as usize * renderer.cell_w + pad) as u32,
                (cfg.rows as usize * renderer.cell_h + pad) as u32,
            ));
        }
        let presenter = present::Presenter::new(&window)?;
        if cfg.background_opacity < 1.0 {
            window.set_transparent(true);
        }
        macos::set_blur(&window, cfg.background_blur);

        let size = window.inner_size();
        let (cols, rows) = renderer.grid_size(size.width as usize, size.height as usize);
        let attach = self.attach_next.take();
        let (id, pane) = self.pane_or_shell(cols, rows, cwd, attach)?;
        pane.pty.resize(
            cols as u16,
            rows as u16,
            renderer.cell_w as u16,
            renderer.cell_h as u16,
        );

        let mut win = Win {
            window,
            presenter,
            pixels: Vec::new(),
            renderer,
            layout: Layout::new(id),
            panes: HashMap::from([(id, pane)]),
            focused: id,
            zoomed: false,
            has_focus: true,
            ns_id: 0,
            on_top: false,
            title_override: None,
            closed_until: None,
            tab_host: None,
            palette: None,
            inspector: false,
            sidebar_cols: if quick.is_none() && cfg.sidebar {
                cfg.sidebar_width as usize
            } else {
                0
            },
            space_name: None,
        };
        win.ns_id = macos::ns_id(&win.window);
        if let Some(host) = tab_of.and_then(|h| self.wins.get(&h)) {
            macos::add_tab(&host.window, &win.window);
        }
        win.relayout();
        let wid = win.window.id();
        self.wins.insert(wid, win);
        self.active = Some(wid);
        self.key_win = Some(wid);
        Ok(wid)
    }

    /// Working directory for a new tab/window/split started from the
    /// focused pane.
    fn inherited_cwd(&self, inherit: bool) -> PathBuf {
        if inherit {
            // The shell's own report (OSC 7) first; it is skipped if the
            // folder doesn't exist here (e.g. reported over ssh).
            win_ref!(self)
                .and_then(|w| w.panes.get(&w.focused))
                .and_then(|p| {
                    p.term
                        .cwd
                        .as_ref()
                        .map(PathBuf::from)
                        .filter(|d| d.is_dir())
                        .or_else(|| p.pty.cwd())
                })
        } else {
            None
        }
        .unwrap_or_else(|| self.user.config.start_dir())
    }

    fn new_window(&mut self, event_loop: &ActiveEventLoop, as_tab: bool) -> bool {
        let inherit = if as_tab {
            self.user.config.tab_inherit_cwd
        } else {
            self.user.config.window_inherit_cwd
        };
        let cwd = self.inherited_cwd(inherit);
        let host = if as_tab { self.active } else { None };
        match self.open_window(event_loop, cwd, host, None) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("silk: new window: {e}");
                false
            }
        }
    }

    /// Closes a window and its shells; quits after the last one.
    /// Windows the user can see (not closed-but-kept-for-undo).
    fn open_windows(&self) -> impl Iterator<Item = (&WindowId, &Win)> {
        self.wins.iter().filter(|(_, w)| w.closed_until.is_none())
    }

    /// How long closed things stay restorable; None = undo is off.
    fn undo_deadline(&self) -> Option<Instant> {
        let secs = self.user.config.undo_timeout;
        (secs > 0.0).then(|| Instant::now() + Duration::from_secs_f32(secs))
    }

    /// Closes a window by the user's request: it is hidden and kept for
    /// `undo_timeout` (its shells keep running), then dropped. The last
    /// open window really closes (and Silk quits).
    fn close_window_undoable(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        let others = self.open_windows().filter(|(w, _)| **w != id).count();
        let Some(until) = self.undo_deadline().filter(|_| others > 0) else {
            self.close_window(event_loop, id);
            return;
        };
        let host = self.tabs_of(id).into_iter().find(|t| *t != id);
        let Some(w) = self.wins.get_mut(&id) else {
            return;
        };
        w.closed_until = Some(until);
        w.tab_host = host;
        w.window.set_visible(false);
        self.undo.push(Undoable::Window(id));
        self.redo.clear();
        self.forget_window(id);
    }

    /// Drops `id` from the focus bookkeeping.
    fn forget_window(&mut self, id: WindowId) {
        if self.drag.is_some() && self.active == Some(id) {
            self.drag = None;
        }
        if self.active == Some(id) {
            self.active = None;
        }
        if self.key_win == Some(id) {
            self.key_win = None;
        }
    }

    /// Tabs `close_tab:<mode>` would close.
    fn doomed_tabs(&self, mode: CloseTabMode) -> Vec<WindowId> {
        let Some(active) = self.active else {
            return Vec::new();
        };
        let tabs = self.tabs_of(active);
        let me = tabs.iter().position(|t| *t == active).unwrap_or(0);
        match mode {
            CloseTabMode::This => vec![active],
            CloseTabMode::Other => tabs.into_iter().filter(|t| *t != active).collect(),
            CloseTabMode::Right => tabs.into_iter().skip(me + 1).collect(),
        }
    }

    /// Programs (other than idle shells) that `action` would close.
    fn running_for(&self, action: &Action) -> Vec<String> {
        let windows: Vec<WindowId> = match action {
            Action::CloseSurface => {
                let Some(w) = win_ref!(self) else {
                    return Vec::new();
                };
                return w
                    .panes
                    .get(&w.focused)
                    .and_then(|p| p.pty.running_program())
                    .into_iter()
                    .collect();
            }
            Action::CloseTab(mode) => self.doomed_tabs(*mode),
            Action::CloseWindow => {
                let Some(active) = self.active else {
                    return Vec::new();
                };
                let tabs = self.tabs_of(active);
                if tabs.is_empty() { vec![active] } else { tabs }
            }
            Action::CloseAllWindows | Action::Quit => {
                self.open_windows().map(|(id, _)| *id).collect()
            }
            _ => return Vec::new(),
        };
        windows
            .iter()
            .filter_map(|id| self.wins.get(id))
            .flat_map(|w| w.panes.values())
            .filter_map(|p| p.pty.running_program())
            .collect()
    }

    /// Asks (in a sheet on the window) whether to close although programs
    /// run; "Close" comes back as UserEvent::ConfirmClose.
    fn ask_confirm_close(&self, action: Action, running: &[String]) {
        let Some(wid) = self.active else { return };
        let Some(w) = win_ref!(self) else { return };
        let mut names: Vec<&str> = running.iter().map(String::as_str).collect();
        names.sort_unstable();
        names.dedup();
        let what = names.join(", ");
        let proxy = self.proxy.clone();
        macos::confirm_sheet(
            &w.window,
            &format!("{what} is still running."),
            "Closing will end it.",
            "Close",
            move || {
                let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action.clone()));
            },
        );
    }

    /// Shows, focuses or hides the dropdown quick terminal.
    fn toggle_quick(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if let Some(id) = self.quick.filter(|id| self.wins.contains_key(id)) {
            let w = &self.wins[&id];
            let shown = w.window.is_visible().unwrap_or(false);
            if shown && w.has_focus {
                w.window.set_visible(false);
            } else {
                w.window.set_visible(true);
                w.window.focus_window();
                macos::activate_app();
            }
            return true;
        }
        // On the screen the user works on (the key window's), else the main one.
        let monitor = self
            .key_win
            .and_then(|id| self.wins.get(&id))
            .and_then(|w| w.window.current_monitor())
            .or_else(|| event_loop.primary_monitor());
        let Some(m) = monitor else { return false };
        let scale = m.scale_factor();
        let pos: LogicalPosition<f64> = m.position().to_logical(scale);
        let full: LogicalSize<f64> = m.size().to_logical(scale);
        let fraction = self.user.config.quick_terminal_height.clamp(0.1, 1.0) as f64;
        let size = LogicalSize::new(full.width, full.height * fraction);
        let cwd = self.user.config.start_dir();
        let Ok(id) = self.open_window(event_loop, cwd, None, Some((pos, size))) else {
            return false;
        };
        self.quick = Some(id);
        if let Some(w) = self.wins.get_mut(&id) {
            w.has_focus = false; // set for real by WindowEvent::Focused
            w.window.focus_window();
        }
        macos::activate_app();
        true
    }

    /// Keys while the focused pane is in copy mode (Cmd shortcuts still
    /// work). Returns true if used.
    fn copy_mode_key(&mut self, event: &KeyEvent) -> bool {
        use engine::copymode::{Key as K, Outcome};
        use winit::keyboard::NamedKey;
        if self.modifiers.super_key() {
            return false;
        }
        let ctrl = self.modifiers.control_key();
        let Some(w) = win!(self) else { return false };
        let Some(p) = w.panes.get_mut(&w.focused) else {
            return false;
        };
        let Some(copy) = &mut p.copy else {
            return false;
        };
        let key = match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) => K::Left,
            Key::Named(NamedKey::ArrowRight) => K::Right,
            Key::Named(NamedKey::ArrowUp) => K::Up,
            Key::Named(NamedKey::ArrowDown) => K::Down,
            Key::Named(NamedKey::PageUp) => K::PageUp,
            Key::Named(NamedKey::PageDown) => K::PageDown,
            Key::Named(NamedKey::Home) => K::Home,
            Key::Named(NamedKey::End) => K::End,
            Key::Named(NamedKey::Enter) => K::Enter,
            Key::Named(NamedKey::Escape) => K::Escape,
            Key::Named(NamedKey::Backspace) => K::Backspace,
            Key::Named(NamedKey::Space) => K::Char(' '),
            _ if ctrl => match input::physical_char(event.physical_key) {
                Some(c) => K::Char(c),
                None => return true,
            },
            _ => match event.text.as_deref().and_then(|t| t.chars().next()) {
                Some(c) if !c.is_control() => K::Char(c),
                // Shift/Alt alone and other keys: swallow, don't leak to the shell.
                _ => return true,
            },
        };
        match copy.key(&mut p.term, key, ctrl) {
            Outcome::Stay => {}
            Outcome::Exit => p.copy = None,
            Outcome::Copy(text) => {
                pbcopy(&text);
                p.copy = None;
            }
        }
        if p.copy.is_none() {
            p.term.scroll_to_bottom();
        }
        w.window.request_redraw();
        true
    }

    /// Keys while the command palette is open. Returns true if used.
    fn palette_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        if self.modifiers.super_key() {
            // Cmd+V pastes into the palette's text.
            if input::physical_char(event.physical_key) == Some('v')
                && let Some(text) = pbpaste()
                && let Some(w) = win!(self)
                && let Some(pal) = &mut w.palette
            {
                pal.query.push_str(&text.replace(['\n', '\r'], " "));
                pal.selected = 0;
                w.window.request_redraw();
                return true;
            }
            return false; // Cmd shortcuts still work (and Cmd+Shift+P closes it).
        }
        let entries = &self.palette_entries;
        let Some(w) = win!(self) else { return false };
        let Some(pal) = &mut w.palette else {
            return false;
        };
        let hits = if pal.ask.is_some() {
            Vec::new()
        } else if pal.places.is_some() {
            pal.place_hits()
        } else {
            palette::filter(entries, &pal.query)
        };
        let mut run = None;
        let mut answered = None;
        let mut jump = None;
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => w.palette = None,
            Key::Named(NamedKey::Enter) if pal.places.is_some() => {
                jump = hits
                    .get(pal.selected)
                    .and_then(|&i| Some(pal.places.as_ref()?[i].to.clone()));
                w.palette = None;
            }
            Key::Named(NamedKey::Enter) if pal.ask.is_some() => {
                if let Some(ask) = pal.ask.take() {
                    answered = Some((ask.then, std::mem::take(&mut pal.query)));
                }
                w.palette = None;
            }
            Key::Named(NamedKey::ArrowDown) => {
                pal.selected = (pal.selected + 1).min(hits.len().saturating_sub(1));
            }
            Key::Named(NamedKey::ArrowUp) => pal.selected = pal.selected.saturating_sub(1),
            Key::Named(NamedKey::Enter) => {
                run = hits.get(pal.selected).map(|&i| entries[i].1.clone());
                w.palette = None;
            }
            Key::Named(NamedKey::Backspace) => {
                pal.query.pop();
                pal.selected = 0;
            }
            _ => {
                if let Some(t) = event
                    .text
                    .as_deref()
                    .filter(|t| !t.chars().any(char::is_control))
                {
                    pal.query.push_str(t);
                    pal.selected = 0;
                }
            }
        }
        w.window.request_redraw();
        if let Some(action) = run {
            self.perform(event_loop, &action);
        }
        if let Some((then, text)) = answered {
            self.answer(then, text);
        }
        if let Some(to) = jump {
            self.sidebar_click(event_loop, to);
        }
        true
    }

    /// Undo: brings back the last thing closed that still exists.
    fn undo_close(&mut self) -> bool {
        while let Some(item) = self.undo.pop() {
            let restored = match item {
                Undoable::Window(id) => self.restore_window(id),
                Undoable::Pane(id) => self.restore_pane(id),
            };
            if restored {
                self.redo.push(item);
                return true;
            }
        }
        false
    }

    fn redo_close(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(item) = self.redo.pop() else {
            return false;
        };
        let redo = std::mem::take(&mut self.redo);
        match item {
            Undoable::Window(id) => self.close_window_undoable(event_loop, id),
            Undoable::Pane(id) => self.close_pane(event_loop, id, true),
        }
        self.redo = redo;
        true
    }

    fn restore_window(&mut self, id: WindowId) -> bool {
        let Some(w) = self.wins.get_mut(&id) else {
            return false;
        };
        if w.closed_until.take().is_none() {
            return false;
        }
        let host = w.tab_host.take();
        w.window.set_visible(true);
        match host
            .and_then(|h| self.wins.get(&h))
            .filter(|h| h.closed_until.is_none())
        {
            Some(h) => macos::add_tab(&h.window, &self.wins[&id].window),
            None => self.wins[&id].window.focus_window(),
        }
        self.active = Some(id);
        true
    }

    fn restore_pane(&mut self, id: PaneId) -> bool {
        let Some(st) = self.stash.remove(&id) else {
            return false;
        };
        let Some(w) = self
            .wins
            .get_mut(&st.win)
            .filter(|w| w.closed_until.is_none())
        else {
            // Its window is gone: the shell goes with it.
            return false;
        };
        // Same panes as before the close (minus this one)? Then the old
        // layout comes back exactly, ratios included.
        let mut before = st.layout.panes();
        before.retain(|p| *p != id);
        let mut now = w.layout.panes();
        before.sort_unstable();
        now.sort_unstable();
        if before == now {
            let divider = w.layout.divider;
            w.layout = st.layout;
            w.layout.divider = divider;
        } else {
            w.layout
                .split(w.focused, id, engine::layout::Direction::Right);
        }
        w.panes.insert(id, st.pane);
        w.zoomed = false;
        w.set_focus(id);
        w.relayout();
        w.window.focus_window();
        self.active = Some(st.win);
        true
    }

    /// Drops closed windows and panes whose undo time ran out. Returns the
    /// next expiry, for the event loop's wake-up.
    fn expire_undo(&mut self, now: Instant) -> Option<Instant> {
        let dead: Vec<WindowId> = self
            .wins
            .iter()
            .filter(|(_, w)| w.closed_until.is_some_and(|t| t <= now))
            .map(|(id, _)| *id)
            .collect();
        for id in dead {
            self.wins.remove(&id);
        }
        self.stash.retain(|_, st| st.until > now);
        let windows = self.wins.values().filter_map(|w| w.closed_until);
        let panes = self.stash.values().map(|st| st.until);
        windows.chain(panes).min()
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        if self.wins.remove(&id).is_none() {
            return;
        }
        if self.quick == Some(id) {
            self.quick = None;
        }
        if self.drag.is_some() && self.active == Some(id) {
            self.drag = None;
        }
        if self.active == Some(id) {
            self.active = None;
        }
        if self.key_win == Some(id) {
            self.key_win = None;
        }
        if self.open_windows().next().is_none() {
            event_loop.exit();
        }
    }

    /// Our windows in `id`'s native tab group, in tab order.
    fn tabs_of(&self, id: WindowId) -> Vec<WindowId> {
        let Some(w) = self.wins.get(&id) else {
            return Vec::new();
        };
        macos::tab_ids(&w.window)
            .into_iter()
            .filter_map(|ns| {
                self.open_windows()
                    .find(|(_, w)| w.ns_id == ns)
                    .map(|(wid, _)| *wid)
            })
            .collect()
    }

    fn focus_window(&self, id: WindowId) {
        if let Some(w) = self.wins.get(&id) {
            w.window.focus_window();
        }
    }

    /// Folder of a pane's shell for saving: its OSC 7 report, else the
    /// process's own cwd.
    fn pane_cwd(p: &Pane) -> Option<PathBuf> {
        p.term
            .cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|d| d.is_dir())
            .or_else(|| p.pty.cwd())
    }

    /// All open windows (not the quick terminal) as a saved session.
    fn session(&self) -> session::Session {
        let mut seen = std::collections::HashSet::new();
        let mut windows = Vec::new();
        // Stable order: windows by their AppKit number.
        let mut ids: Vec<(usize, WindowId)> = self
            .open_windows()
            .filter(|(id, _)| Some(**id) != self.quick)
            .map(|(id, w)| (w.ns_id, *id))
            .collect();
        ids.sort();
        for (_, id) in ids {
            if seen.contains(&id) {
                continue;
            }
            let mut group = self.tabs_of(id);
            if group.is_empty() {
                group = vec![id];
            }
            seen.extend(group.iter().copied());
            let Some(first) = self.wins.get(&group[0]) else {
                continue;
            };
            let scale = first.window.scale_factor();
            let pos = first
                .window
                .outer_position()
                .map(|p| p.to_logical::<f64>(scale))
                .unwrap_or(LogicalPosition::new(100.0, 100.0));
            let size = first.window.inner_size().to_logical::<f64>(scale);
            let home = self.user.config.start_dir();
            let tabs = group
                .iter()
                .filter_map(|id| self.wins.get(id))
                .map(|w| {
                    let tree = w.layout.tree().map(&mut |pid| session::Leaf {
                        cwd: w
                            .panes
                            .get(&pid)
                            .and_then(Self::pane_cwd)
                            .unwrap_or_else(|| home.clone())
                            .to_string_lossy()
                            .into_owned(),
                        terminal: w
                            .panes
                            .get(&pid)
                            .and_then(|p| p.pty.core_id())
                            .map(String::from),
                    });
                    session::SavedTab {
                        title: w.title_override.clone(),
                        layout: session::SavedNode::from_tree(&tree),
                        focused: w
                            .layout
                            .panes()
                            .iter()
                            .position(|p| *p == w.focused)
                            .unwrap_or(0),
                    }
                })
                .collect();
            let selected = self
                .key_win
                .and_then(|k| group.iter().position(|g| *g == k))
                .unwrap_or(0);
            let space = group
                .iter()
                .find_map(|g| self.wins.get(g)?.space_name.clone());
            windows.push(session::SavedWindow {
                space,
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                tabs,
                selected,
            });
        }
        session::Session { windows }
    }

    /// Reopens saved windows, tabs and splits (fresh shells in the saved
    /// folders). False if nothing could be opened.
    fn restore_session(&mut self, event_loop: &ActiveEventLoop, s: session::Session) -> bool {
        let home = self.user.config.start_dir();
        let folder = |cwd: String| {
            let p = PathBuf::from(cwd);
            if p.is_dir() { p } else { home.clone() }
        };
        let mut any = false;
        for saved in s.windows {
            let mut group: Vec<WindowId> = Vec::new();
            for tab in saved.tabs {
                let tree = tab
                    .layout
                    .to_tree()
                    .map(&mut |l| (folder(l.cwd), l.terminal));
                let leaves: Vec<(PathBuf, Option<String>)> =
                    tree.leaves().into_iter().cloned().collect();
                self.attach_next = leaves[0].1.clone();
                let Ok(wid) = self.open_window(
                    event_loop,
                    leaves[0].0.clone(),
                    group.first().copied(),
                    None,
                ) else {
                    continue;
                };
                if group.is_empty() {
                    let w = &self.wins[&wid];
                    w.window
                        .set_outer_position(LogicalPosition::new(saved.x, saved.y));
                    let _ = w
                        .window
                        .request_inner_size(LogicalSize::new(saved.width, saved.height));
                }
                group.push(wid);
                any = true;
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.space_name = saved.space.clone();
                }
                if let Err(e) = self.fill_layout(wid, &tree, tab.focused) {
                    eprintln!("silk: restoring splits: {e}");
                }
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.title_override = tab.title;
                    w.update_title();
                }
            }
            if let Some(id) = group.get(saved.selected).or(group.first()) {
                self.focus_window(*id);
            }
        }
        any
    }

    /// Gives a freshly opened window (one pane) the saved split `tree`:
    /// the first leaf is the existing pane, the rest get new shells.
    fn fill_layout(
        &mut self,
        wid: WindowId,
        tree: &Tree<(PathBuf, Option<String>)>,
        focused: usize,
    ) -> Result<(), String> {
        let leaves = tree.leaves();
        if leaves.len() < 2 {
            return Ok(());
        }
        let (first, cols, rows) = {
            let w = &self.wins[&wid];
            (
                w.focused,
                w.panes[&w.focused].term.cols(),
                w.panes[&w.focused].term.rows(),
            )
        };
        let mut ids = vec![first];
        let mut panes = Vec::new();
        for (cwd, terminal) in &leaves[1..] {
            let (id, pane) = self.pane_or_shell(cols, rows, cwd.clone(), terminal.clone())?;
            ids.push(id);
            panes.push((id, pane));
        }
        let mut next = ids.iter().copied();
        let shaped = tree.clone().map(&mut |_| next.next().unwrap_or(first));
        let w = self.wins.get_mut(&wid).ok_or("window is gone")?;
        w.panes.extend(panes);
        w.layout = Layout::from_tree(&shaped);
        w.focused = ids.get(focused).copied().unwrap_or(first);
        w.relayout();
        w.window.request_redraw();
        Ok(())
    }

    /// Selects tab `index` (0-based, clamped) of the active window's group.
    fn goto_tab(&self, index: TabTarget) -> bool {
        let Some(active) = self.active else {
            return false;
        };
        let tabs = self.tabs_of(active);
        if tabs.len() < 2 {
            return false;
        }
        let cur = tabs.iter().position(|t| *t == active).unwrap_or(0);
        let n = tabs.len();
        let to = match index {
            TabTarget::Index(i) => i.min(n - 1),
            TabTarget::Last => n - 1,
            TabTarget::Offset(d) => (cur as isize + d).rem_euclid(n as isize) as usize,
        };
        if to == cur {
            return false;
        }
        self.focus_window(tabs[to]);
        true
    }

    fn draw(&mut self) {
        let Some(wid) = self.active else { return };
        let side_rows = if self.wins.get(&wid).is_some_and(|w| w.sidebar_cols > 0) {
            self.sidebar_rows(wid)
        } else {
            Vec::new()
        };
        self.sidebar_clicks
            .insert(wid, side_rows.iter().map(|r| r.click.clone()).collect());
        let hover = self.sidebar_hover;
        let Some(w) = win!(self) else { return };
        let size = w.window.inner_size();
        let (width, height) = (size.width as usize, size.height as usize);
        if width == 0 || height == 0 {
            return;
        }
        w.pixels.resize(width * height, 0);
        let rects = w.rects();
        let focused_rect = w.rect_of(w.focused);
        let side_rect = w.sidebar_rect();
        let cell = (w.renderer.cell_w, w.renderer.cell_h);
        for p in w.panes.values_mut() {
            p.term.cell_px = cell;
            if let Some(search) = &mut p.search {
                search.refresh(&mut p.term);
            }
        }
        let dividers = if w.zoomed {
            Vec::new()
        } else {
            w.layout.dividers(w.area())
        };
        let theme = &self.user.theme;
        let cfg = &self.user.config;
        let mut frame = Frame {
            buf: &mut w.pixels[..],
            width,
            height,
        };
        let full = Rect {
            x: 0,
            y: 0,
            w: frame.width,
            h: frame.height,
        };
        render::fill_rect(
            frame.buf,
            frame.width,
            full,
            0,
            0,
            frame.width,
            frame.height,
            theme.background,
        );
        for d in dividers {
            render::fill_rect(
                frame.buf,
                frame.width,
                full,
                d.x,
                d.y,
                d.w,
                d.h,
                theme.split_divider,
            );
        }
        let several = rects.len() > 1;
        for (id, rect) in rects {
            let Some(pane) = w.panes.get(&id) else {
                continue;
            };
            let focused = id == w.focused;
            let opts = DrawOptions {
                theme,
                cursor_shape: cfg.cursor_shape(),
                focused: focused && w.has_focus,
                opacity: if several && !focused {
                    cfg.unfocused_split_opacity
                } else {
                    1.0
                },
                bold_is_bright: cfg.bold_is_bright,
                matches: pane.search.as_ref().map_or(&[], |s| &s.matches[..]),
                current_match: pane.search.as_ref().and_then(|s| s.current),
                cursor_blink_off: self.blink_off,
                ligatures: cfg.font_ligatures,
                link: self
                    .hover_link
                    .as_ref()
                    .filter(|(p, _, _)| *p == id)
                    .map(|(_, span, _)| *span),
            };
            w.renderer.draw(&mut frame, rect, &pane.term, &opts);
            if let Some(copy) = &pane.copy {
                let top = pane.term.view_to_line(0);
                if let Some(row) = copy.cursor.line.checked_sub(top)
                    && row < pane.term.rows()
                {
                    w.renderer
                        .draw_cell_box(&mut frame, rect, copy.cursor.col, row, theme.cursor);
                }
                w.renderer
                    .draw_overlay(&mut frame, rect, &copy.label(), theme);
            } else if let Some(search) = &pane.search {
                w.renderer
                    .draw_overlay(&mut frame, rect, &search.label(), theme);
            } else if focused && let Some((table, _)) = self.key_tables.last() {
                // Which key table is active, like a vim mode indicator.
                w.renderer.draw_overlay(&mut frame, rect, table, theme);
            } else if let Some((_, symbol, words)) = pane.badge() {
                w.renderer
                    .draw_overlay(&mut frame, rect, &format!("{symbol} {words}"), theme);
            }
        }
        if let Some(side) = side_rect {
            use sidebar::Tone;
            let p = &theme.palette;
            let dim = engine::render::mix(theme.background, theme.foreground, 0.55);
            let rows: Vec<engine::render::PanelRow> = side_rows
                .iter()
                .map(|r| {
                    let (color, mark_color, bold) = match r.tone {
                        Tone::Heading => (dim, dim, true),
                        Tone::Normal => (theme.foreground, theme.foreground, false),
                        Tone::Dim => (dim, dim, false),
                        Tone::Current => (theme.foreground, theme.cursor, true),
                        Tone::Alert => (theme.foreground, p[9], true),
                        Tone::Working => (theme.foreground, p[11], false),
                        Tone::Done => (theme.foreground, p[10], false),
                    };
                    engine::render::PanelRow {
                        mark: &r.mark,
                        text: &r.text,
                        color,
                        mark_color,
                        bold,
                        indent: r.indent,
                        clickable: r.click.is_some(),
                    }
                })
                .collect();
            w.renderer
                .draw_side_panel(&mut frame, side, &rows, hover, theme);
        }
        if w.inspector
            && let Some(rect) = focused_rect
            && let Some(p) = w.panes.get(&w.focused)
        {
            let mut lines = vec![format!(
                "INSPECTOR  pane {}  pid {}  running {}",
                w.focused,
                p.pty.pid(),
                p.pty.running_program().unwrap_or_else(|| "shell".into())
            )];
            lines.push(format!(
                "font      {} {}pt  cell {}x{}px  scale {}",
                cfg.font_family,
                w.renderer.font_size(),
                w.renderer.cell_w,
                w.renderer.cell_h,
                w.renderer.scale()
            ));
            lines.extend(p.term.inspect());
            lines.push("keys (newest last):".into());
            lines.extend(self.key_log.iter().cloned());
            w.renderer.draw_panel(&mut frame, rect, &lines, theme);
        }
        if let Some(pal) = &w.palette
            && let Some(places) = &pal.places
        {
            let rows: Vec<(String, String)> = pal
                .place_hits()
                .iter()
                .map(|&i| (places[i].title.clone(), places[i].detail.clone()))
                .collect();
            w.renderer
                .draw_palette(&mut frame, full, &pal.query, &rows, pal.selected, theme);
        } else if let Some(pal) = &w.palette
            && let Some(ask) = &pal.ask
        {
            let rows = vec![(ask.label.clone(), "Enter · Esc".to_string())];
            w.renderer
                .draw_palette(&mut frame, full, &pal.query, &rows, 0, theme);
        } else if let Some(pal) = &w.palette {
            let hits = palette::filter(&self.palette_entries, &pal.query);
            let rows: Vec<(String, String)> = hits
                .iter()
                .map(|&i| {
                    let (title, action) = &self.palette_entries[i];
                    let keys = self
                        .user
                        .keybinds
                        .triggers_for(action)
                        .first()
                        .map(menu::trigger_label)
                        .unwrap_or_default();
                    (title.to_string(), keys)
                })
                .collect();
            w.renderer
                .draw_palette(&mut frame, full, &pal.query, &rows, pal.selected, theme);
        }
        let opacity = if self.opaque_override {
            1.0
        } else {
            cfg.background_opacity
        };
        w.presenter
            .present(&w.pixels, width, height, theme.background, opacity);
    }

    /// The focused window, if its focused pane has a blinking cursor.
    fn blinking_window(&self) -> Option<WindowId> {
        let id = self.key_win?;
        let w = self.wins.get(&id)?;
        let p = w.panes.get(&w.focused)?;
        let blink = p.term.cursor_blink.unwrap_or(self.user.config.cursor_blink);
        (w.has_focus && blink && p.term.cursor_on_screen().is_some()).then_some(id)
    }

    /// Shows the cursor and starts a new blink period (after typing or
    /// output, so the cursor never vanishes while things happen).
    fn restart_blink(&mut self) {
        self.blink_off = false;
        self.blink_at = Instant::now() + BLINK;
    }

    /// Makes the window that holds `pane` the active one.
    fn activate_pane_window(&mut self, pane: PaneId) -> bool {
        let found = self
            .wins
            .iter()
            .find(|(_, w)| w.panes.contains_key(&pane))
            .map(|(id, _)| *id);
        if found.is_some() {
            self.active = found;
        }
        found.is_some()
    }

    fn on_pty_output(&mut self, id: PaneId, bytes: &[u8]) {
        if let Some(st) = self.stash.get_mut(&id) {
            // Closed but kept for Undo: keep its screen up to date.
            let p = &mut st.pane;
            p.parser.advance(&mut p.term, bytes);
            let replies = std::mem::take(&mut p.term.responses);
            if p.pty.answers_queries() {
                p.pty.write(&replies);
            }
            p.term.requests.clear();
            return;
        }
        if !self.activate_pane_window(id) {
            return;
        }
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        p.parser.advance(&mut p.term, bytes);
        if !p.term.responses.is_empty() {
            let replies = std::mem::take(&mut p.term.responses);
            if p.pty.answers_queries() {
                p.pty.write(&replies);
            }
        }
        if let Some(search) = &mut p.search {
            search.dirty = true;
        }
        let requests = std::mem::take(&mut p.term.requests);
        let focused_output = id == w.focused && w.has_focus;
        if p.term.title_changed {
            p.term.title_changed = false;
            if id == w.focused {
                w.update_title();
            }
        }
        // winit merges many redraw requests into one frame.
        w.window.request_redraw();
        if focused_output {
            self.restart_blink();
        }
        for r in requests {
            self.on_term_request(id, r);
        }
    }

    /// A program reported its status (OSC 7501). Only its own record
    /// counts here; child records (subagents) are for the sidebar.
    fn on_status(&mut self, id: PaneId, report: engine::status::Report) {
        if !report.id.is_empty() {
            return;
        }
        let notify_on = self.user.config.desktop_notifications;
        let Some(w) = win!(self) else { return };
        let looking = w.has_focus && w.focused == id;
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        let before = p.status.as_ref().map(|s| s.state.clone());
        let after = report.state.clone();
        p.status = (after != "clear").then_some(report);
        p.status_seen = looking;
        let became = |s: &str| after == s && before.as_deref() != Some(s);
        // Tell the user when an agent needs them or finished, unless they
        // are looking at it.
        if !looking && (became("blocked") || became("done") || became("error")) {
            let words = p.badge().map(|b| b.2).unwrap_or_else(|| after.clone());
            let msg = p.status.as_ref().map(|s| s.msg.clone()).unwrap_or_default();
            if notify_on {
                notify(&words, if msg.is_empty() { &p.term.title } else { &msg });
            }
            w.window
                .request_user_attention(Some(UserAttentionType::Informational));
        }
        w.update_title();
        w.window.request_redraw();
    }

    /// Lifecycle news from the core: refresh the sidebar's list soon
    /// (events can come in bursts).
    fn on_core_event(&mut self, ev: &serde_json::Value) {
        if ev["ev"] == "status"
            && let Some(t) = ev["t"].as_str()
            && let Some(pane) = self.core_routes.lock().ok().and_then(|r| r.get(t).copied())
            && self.activate_pane_window(pane)
        {
            let report =
                serde_json::from_value::<Option<engine::status::Report>>(ev["status"].clone())
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| engine::status::Report {
                        state: "clear".into(),
                        ..Default::default()
                    });
            self.on_status(pane, report);
        }
        let soon = Instant::now() + Duration::from_millis(150);
        if self.core_refresh_at.is_none_or(|t| t > soon) {
            self.core_refresh_at = Some(soon);
        }
    }

    fn refresh_core_infos(&mut self) {
        let Some(client) = self.core.clone() else {
            return;
        };
        if let Ok(v) = client.call(daemon::proto::Op::Ls { all: false })
            && let Ok(list) = serde_json::from_value(v)
        {
            self.core_infos = list;
        }
        for w in self.wins.values().filter(|w| w.sidebar_cols > 0) {
            w.window.request_redraw();
        }
    }

    /// The sidebar's rows as seen from window `current`.
    fn sidebar_rows(&self, current: WindowId) -> Vec<sidebar::Row<WindowId, PaneId>> {
        use sidebar::{AgentInfo, BackgroundInfo, Click, SpaceInfo, TabInfo};
        let mut ids: Vec<(usize, WindowId)> = self
            .open_windows()
            .filter(|(id, _)| Some(**id) != self.quick)
            .map(|(id, w)| (w.ns_id, *id))
            .collect();
        ids.sort();
        let mut seen = std::collections::HashSet::new();
        let mut spaces = Vec::new();
        for (_, id) in ids {
            if seen.contains(&id) {
                continue;
            }
            let mut group = self.tabs_of(id);
            if group.is_empty() {
                group = vec![id];
            }
            seen.extend(group.iter().copied());
            let first = &self.wins[&group[0]];
            let name = group
                .iter()
                .filter_map(|g| self.wins.get(g)?.space_name.clone())
                .next()
                .unwrap_or_else(|| {
                    first
                        .panes
                        .get(&first.focused)
                        .and_then(Self::pane_cwd)
                        .map(|p| sidebar::short_place(&p.to_string_lossy()))
                        .unwrap_or_else(|| "space".into())
                });
            let tabs = group
                .iter()
                .filter_map(|g| Some((*g, self.wins.get(g)?)))
                .map(|(g, w)| TabInfo {
                    window: g,
                    title: w.title_override.clone().unwrap_or_else(|| {
                        w.panes.get(&w.focused).map(Pane::title).unwrap_or_default()
                    }),
                    current: g == current,
                    mark: w
                        .panes
                        .values()
                        .filter_map(Pane::badge)
                        .max_by_key(|b| b.0)
                        .map(|b| b.1),
                })
                .collect();
            spaces.push(SpaceInfo { name, tabs });
        }

        let mut agents = Vec::new();
        let mut shown = std::collections::HashSet::new();
        for (wid, w) in self.open_windows() {
            for (pid, p) in &w.panes {
                if let Some(t) = p.pty.core_id() {
                    shown.insert(t.to_string());
                }
                let Some(s) = &p.status else { continue };
                if s.state == "idle" || (s.state == "done" && p.status_seen) {
                    continue;
                }
                agents.push(AgentInfo {
                    state: s.state.clone(),
                    app: s.app.clone(),
                    place: Self::pane_cwd(p)
                        .map(|c| sidebar::short_place(&c.to_string_lossy()))
                        .unwrap_or_default(),
                    progress: s.progress,
                    at: Click::Pane(*wid, *pid),
                });
            }
        }
        let mut background = Vec::new();
        for i in self.core_infos.iter().filter(|i| !shown.contains(&i.id)) {
            let place = sidebar::short_place(i.where_.as_deref().unwrap_or(&i.cwd));
            match &i.status {
                Some(s) if s.state != "idle" => agents.push(AgentInfo {
                    state: s.state.clone(),
                    app: s.app.clone(),
                    place: format!("{place} ({})", i.id),
                    progress: s.progress,
                    at: Click::Terminal(i.id.clone()),
                }),
                _ => background.push(BackgroundInfo {
                    id: i.id.clone(),
                    label: i
                        .name
                        .clone()
                        .or_else(|| i.foreground.clone())
                        .unwrap_or_else(|| format!("{} · {place}", i.command)),
                }),
            }
        }
        sidebar::build(&spaces, &agents, &background)
    }

    /// What a plugin command learns about where it was started from.
    fn plugin_context(&self) -> Vec<(&'static str, String)> {
        let mut extra = Vec::new();
        let mut ctx = serde_json::Map::new();
        if let Some(w) = win_ref!(self)
            && let Some(p) = w.panes.get(&w.focused)
        {
            if let Some(t) = p.pty.core_id() {
                extra.push(("SILK_PLUGIN_TERMINAL", t.to_string()));
                ctx.insert("terminal".into(), t.into());
            }
            if let Some(cwd) = Self::pane_cwd(p) {
                let cwd = cwd.to_string_lossy().into_owned();
                extra.push(("SILK_PLUGIN_CWD", cwd.clone()));
                ctx.insert("cwd".into(), cwd.into());
            }
            if let Some(sel) = p.term.selection_text() {
                ctx.insert("selection".into(), sel.into());
            }
            ctx.insert("title".into(), p.title().into());
            if let Some(s) = &p.status {
                ctx.insert("status".into(), serde_json::json!(s));
            }
        }
        extra.push((
            "SILK_PLUGIN_CONTEXT_JSON",
            serde_json::Value::Object(ctx).to_string(),
        ));
        extra
    }

    fn run_plugin_action(&mut self, name: &str) -> bool {
        let Some((p, action)) = daemon::plugins::find_action(name) else {
            eprintln!("silk: no plugin action {name}");
            return false;
        };
        let mut extra = self.plugin_context();
        extra.push(("SILK_PLUGIN_ACTION_ID", name.to_string()));
        match p.spawn(&action.command, &p.env(&extra)) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("silk: plugin: {e}");
                false
            }
        }
    }

    /// Starts a plugin pane's command in the core, then shows it as a
    /// split or a tab.
    fn open_plugin_pane(&mut self, event_loop: &ActiveEventLoop, name: &str) -> bool {
        let Some((p, entry)) = daemon::plugins::find_pane(name) else {
            eprintln!("silk: no plugin pane {name}");
            return false;
        };
        let mut extra = self.plugin_context();
        extra.push(("SILK_PLUGIN_ENTRYPOINT_ID", name.to_string()));
        let mut spec = daemon::server::default_spec(&self.user, &entry.command, p.root.clone());
        spec.env.extend(p.env(&extra));
        let started = self.core_client().and_then(|c| {
            c.call(daemon::proto::Op::Run(daemon::proto::Run {
                spec: Some(spec),
                cwd: Some(p.root.to_string_lossy().into_owned()),
                name: Some(entry.title.clone()),
                window: true,
                notify: false,
                ..Default::default()
            }))
            .map_err(|e| e.message)
        });
        let t = match started {
            Ok(v) => v["id"].as_str().unwrap_or_default().to_string(),
            Err(e) => {
                eprintln!("silk: plugin pane {name}: {e}");
                return false;
            }
        };
        if entry.placement == "tab" {
            self.attach_next = Some(t);
            let cwd = p.root.clone();
            let host = self.active;
            let ok = self.open_window(event_loop, cwd, host, None);
            self.attach_next = None;
            if let Err(e) = &ok {
                eprintln!("silk: plugin pane {name}: {e}");
            }
            ok.is_ok()
        } else {
            self.new_split_with(engine::layout::Direction::Right, Some(t))
        }
    }

    /// Every pane in every window (agents first, then by space and tab)
    /// and every core terminal no window shows: the Go To list.
    fn places(&self) -> Vec<palette::Place> {
        use sidebar::Click;
        let mut out: Vec<(u8, palette::Place)> = Vec::new();
        let mut shown = std::collections::HashSet::new();
        for (wid, w) in self.open_windows() {
            if Some(*wid) == self.quick {
                continue;
            }
            // The tab's own title, without its agent mark.
            let tab = w
                .title_override
                .clone()
                .unwrap_or_else(|| w.panes.get(&w.focused).map(Pane::title).unwrap_or_default());
            let space = w.space_name.clone().unwrap_or_else(|| {
                w.panes
                    .get(&w.focused)
                    .and_then(Self::pane_cwd)
                    .map(|p| sidebar::short_place(&p.to_string_lossy()))
                    .unwrap_or_default()
            });
            for id in w.layout.panes() {
                let Some(p) = w.panes.get(&id) else { continue };
                if let Some(t) = p.pty.core_id() {
                    shown.insert(t.to_string());
                }
                let (urgency, mark, words) = match p.badge() {
                    Some((u, m, words)) => (u, m, words),
                    None => (0, " ", String::new()),
                };
                let place = Self::pane_cwd(p)
                    .map(|c| sidebar::short_place(&c.to_string_lossy()))
                    .unwrap_or_default();
                out.push((
                    urgency,
                    palette::Place {
                        title: format!("{mark} {}", p.title()),
                        detail: {
                            // Space, tab, folder and status, each once.
                            let title = p.title();
                            let mut parts: Vec<&str> = Vec::new();
                            for part in
                                [space.as_str(), tab.as_str(), place.as_str(), words.as_str()]
                            {
                                if !part.is_empty() && part != title && !parts.contains(&part) {
                                    parts.push(part);
                                }
                            }
                            parts.join(" · ")
                        },
                        to: Click::Pane(*wid, id),
                    },
                ));
            }
        }
        for i in self.core_infos.iter().filter(|i| !shown.contains(&i.id)) {
            let state = i
                .status
                .as_ref()
                .map(|s| s.state.clone())
                .unwrap_or_default();
            let urgency = match state.as_str() {
                "blocked" => 4,
                "error" => 3,
                "done" => 2,
                "working" => 1,
                _ => 0,
            };
            out.push((
                urgency,
                palette::Place {
                    title: format!(
                        "▸ {} {}",
                        i.id,
                        i.name.clone().unwrap_or_else(|| i.command.clone())
                    ),
                    detail: format!(
                        "background · {} {state}",
                        sidebar::short_place(i.where_.as_deref().unwrap_or(&i.cwd))
                    ),
                    to: Click::Terminal(i.id.clone()),
                },
            ));
        }
        // Agents that need you first; otherwise keep window order.
        out.sort_by_key(|(u, _)| std::cmp::Reverse(*u));
        out.into_iter().map(|(_, p)| p).collect()
    }

    /// Runs what a sidebar row does.
    fn sidebar_click(
        &mut self,
        event_loop: &ActiveEventLoop,
        click: sidebar::Click<WindowId, PaneId>,
    ) {
        use sidebar::Click;
        match click {
            Click::Window(w) => self.focus_window(w),
            Click::Pane(w, p) => {
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.set_focus(p);
                    win.window.request_redraw();
                }
            }
            Click::Terminal(t) => {
                // Show it as a new tab here.
                self.attach_next = Some(t);
                let cwd = self.user.config.start_dir();
                let host = self.active;
                if let Err(e) = self.open_window(event_loop, cwd, host, None) {
                    eprintln!("silk: open terminal: {e}");
                }
                self.attach_next = None;
                self.on_core_event(&serde_json::Value::Null);
            }
        }
    }

    /// Something a program in pane `id` asked for (OSC 52, 9, 777, BEL...).
    fn on_term_request(&mut self, id: PaneId, request: Request) {
        let cfg = &self.user.config;
        let theme = &self.user.theme;
        let Some(w) = win!(self) else { return };
        match request {
            Request::Clipboard(text) if cfg.clipboard_write => pbcopy(&text),
            Request::Clipboard(_) => {}
            Request::Notify(title, body) if cfg.desktop_notifications => {
                let title = if title.is_empty() { w.title() } else { title };
                notify(&title, &body);
            }
            Request::Notify(..) => {}
            Request::Bell => {
                // Like Ghostty's bell "attention": bounce the Dock icon
                // when Silk isn't in front.
                if !w.has_focus {
                    w.window
                        .request_user_attention(Some(UserAttentionType::Informational));
                }
            }
            Request::ColorQuery(_)
                if w.panes.get(&id).is_some_and(|p| !p.pty.answers_queries()) => {}
            Request::ColorQuery(n) => {
                let color = match n {
                    10 => theme.foreground,
                    11 => theme.background,
                    _ => theme.cursor,
                };
                let (r, g, b) = ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff);
                let reply =
                    format!("\x1b]{n};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
                if let Some(p) = w.panes.get_mut(&id) {
                    p.pty.write(reply.as_bytes());
                }
            }
            // Core panes get their status from the core's events (which
            // also carry statuses set by agent hooks), not twice.
            Request::Status(_) if w.panes.get(&id).is_some_and(|p| p.pty.core_id().is_some()) => {}
            Request::Status(report) => self.on_status(id, report),
            Request::Prompt => {
                if let Some(p) = w.panes.get_mut(&id)
                    && p.status.take().is_some()
                {
                    w.update_title();
                    w.window.request_redraw();
                }
            }
        }
    }

    /// A shell exited (or its pane was closed): drop the pane, give its
    /// space to the neighbor, and close the window after the last one.
    /// `undoable`: closed by the user (not by the shell exiting), so it
    /// can come back with Undo for a while.
    fn close_pane(&mut self, event_loop: &ActiveEventLoop, id: PaneId, undoable: bool) {
        if !undoable && self.stash.remove(&id).is_some() {
            return;
        }
        if !self.activate_pane_window(id) {
            return;
        }
        let until = self.undo_deadline().filter(|_| undoable);
        let Some(w) = win!(self) else { return };
        if w.panes.len() == 1 {
            let wid = w.window.id();
            if undoable {
                self.close_window_undoable(event_loop, wid);
            } else {
                self.close_window(event_loop, wid);
            }
            return;
        }
        let layout = w.layout.clone();
        let wid = w.window.id();
        let Some(pane) = w.panes.remove(&id) else {
            return;
        };
        if let Some(until) = until {
            self.stash.insert(
                id,
                Stashed {
                    pane,
                    win: wid,
                    layout,
                    until,
                },
            );
            self.undo.push(Undoable::Pane(id));
            self.redo.clear();
        }
        let Some(w) = win!(self) else { return };
        if w.focused == id {
            w.focused = w.layout.next(id, -1).filter(|p| *p != id).unwrap_or(id);
        }
        w.layout.remove(id);
        if !w.panes.contains_key(&w.focused) {
            w.focused = w.layout.panes()[0];
        }
        w.zoomed = false;
        if self.drag.is_some_and(|(p, _)| p == id) {
            self.drag = None;
        }
        w.update_title();
        w.relayout();
    }

    fn new_split(&mut self, dir: engine::layout::Direction) -> bool {
        self.new_split_with(dir, None)
    }

    /// A split with a new shell, or (`existing`) a core terminal.
    fn new_split_with(&mut self, dir: engine::layout::Direction, existing: Option<String>) -> bool {
        let cwd = self.inherited_cwd(self.user.config.split_inherit_cwd);
        let Some(w) = win_ref!(self) else {
            return false;
        };
        // Start at the current size; relayout fixes it right after.
        let (cols, rows) = w
            .panes
            .get(&w.focused)
            .map(|p| (p.term.cols(), p.term.rows()))
            .unwrap_or((80, 24));
        let (id, pane) = match self.open_pane(cols, rows, cwd, existing) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("silk: split: {e}");
                return false;
            }
        };
        let Some(w) = win!(self) else { return false };
        w.panes.insert(id, pane);
        w.layout.split(w.focused, id, dir);
        w.set_focus(id);
        w.zoomed = false;
        w.update_title();
        w.relayout();
        true
    }

    fn on_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        self.restart_blink();
        self.log_key(event);
        if self.palette_key(event_loop, event) {
            return;
        }
        if self.copy_mode_key(event) {
            return;
        }
        let mods = input::mods_bits(self.modifiers);
        let key_plain = event.key_without_modifiers();
        let physical = input::physical_char(event.physical_key);

        // Match the layout's key first, then the physical (US) key, so
        // Cmd+K works on a Russian layout too.
        let candidates: Vec<engine::keybind::Trigger> = [
            input::trigger_for(&key_plain, mods),
            physical.and_then(|c| {
                let c = c.to_string();
                input::trigger_for(&Key::Character(c.as_str().into()), mods)
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        let binding = if is_modifier_key(&event.logical_key) {
            // Shift/Ctrl/... alone never end or break a key sequence.
            None
        } else {
            match self.match_keys(&candidates) {
                KeyOutcome::Pending => {
                    // Kept in case the sequence ends up sent to the program.
                    if let Some(b) = self.encode_key(event, &key_plain, physical, mods) {
                        self.pending_bytes.extend(b);
                    }
                    return;
                }
                KeyOutcome::Binding(b) => Some(b),
                KeyOutcome::Nothing => None,
            }
        };
        if let Some(binding) = binding {
            let performed = self.perform(event_loop, &binding.action);
            let consumed = (performed || !binding.performable) && !binding.unconsumed;
            if consumed {
                return;
            }
        }
        if self.search_key(event) {
            return;
        }

        let hide_mouse = self.user.config.mouse_hide_while_typing;
        let bytes = self.encode_key(event, &key_plain, physical, mods);
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&w.focused) else {
            return;
        };
        if let Some(bytes) = bytes
            && !p.read_only
        {
            p.pty.write(&bytes);
            p.term.scroll_to_bottom();
            if hide_mouse {
                w.window.set_cursor_visible(false);
            }
            w.window.request_redraw();
        }
    }

    /// Remembers a key press for the inspector (only while it's open).
    fn log_key(&mut self, event: &KeyEvent) {
        if !win_ref!(self).is_some_and(|w| w.inspector) {
            return;
        }
        let mods = input::mods_bits(self.modifiers);
        let key_plain = event.key_without_modifiers();
        let physical = input::physical_char(event.physical_key);
        let trigger = input::trigger_for(&key_plain, mods)
            .map(|t| t.to_string())
            .unwrap_or_else(|| format!("{:?}", event.logical_key));
        let bytes = self
            .encode_key(event, &key_plain, physical, mods)
            .map(|b| format!("{:?}", String::from_utf8_lossy(&b)))
            .unwrap_or_else(|| "-".into());
        let phys = physical.map(|c| format!(" (key {c})")).unwrap_or_default();
        self.key_log.push_back(format!(
            "  {trigger}{phys}  text {:?}  sends {bytes}",
            event.text
        ));
        while self.key_log.len() > 8 {
            self.key_log.pop_front();
        }
    }

    /// Bytes a key sends to the focused pane's program.
    fn encode_key(
        &self,
        event: &KeyEvent,
        key_plain: &Key,
        physical: Option<char>,
        mods: u8,
    ) -> Option<Vec<u8>> {
        let w = win_ref!(self)?;
        let p = w.panes.get(&w.focused)?;
        input::encode(&KeyInput {
            key: &event.logical_key,
            key_plain,
            text: event.text.as_deref(),
            physical,
            mods,
            app_cursor: p.term.app_cursor,
            option_as_alt: self.user.config.option_as_alt,
            kitty: p.term.kitty_flags(),
        })
    }

    /// Sends the keys of an unfinished sequence to the program (when the
    /// sequence breaks, or on end_key_sequence), like Ghostty.
    fn flush_pending_keys(&mut self) {
        self.pending_keys.clear();
        let bytes = std::mem::take(&mut self.pending_bytes);
        if bytes.is_empty() {
            return;
        }
        if let Some(w) = win!(self)
            && let Some(p) = w.panes.get_mut(&w.focused)
            && !p.read_only
        {
            p.pty.write(&bytes);
        }
    }

    /// Feeds a key into keybind matching (with any key sequence in
    /// progress, and the active key tables). A key that breaks a sequence
    /// flushes the keys so far to the program and is tried on its own.
    fn match_keys(&mut self, candidates: &[engine::keybind::Trigger]) -> KeyOutcome {
        use engine::keybind::SeqMatch;
        let tables: Vec<String> = self.key_tables.iter().map(|(n, _)| n.clone()).collect();
        for _ in 0..2 {
            // Every spelling of the key (layout, then physical) before any
            // catch_all, so `т` doesn't hide a binding for `n`.
            let tries = candidates
                .iter()
                .map(|t| (t, false))
                .chain(candidates.iter().map(|t| (t, true)));
            for (t, catch_all) in tries {
                let mut typed = self.pending_keys.clone();
                typed.push(t.clone());
                match self.user.keybinds.lookup_in(&tables, &typed, catch_all) {
                    SeqMatch::Done(b) => {
                        let b = b.clone();
                        self.pending_keys.clear();
                        self.pending_bytes.clear();
                        // A one-shot table ends with its first binding.
                        if self.key_tables.last().is_some_and(|(_, once)| *once) {
                            self.key_tables.pop();
                            self.redraw_all();
                        }
                        return KeyOutcome::Binding(b);
                    }
                    SeqMatch::Prefix => {
                        self.pending_keys = typed;
                        return KeyOutcome::Pending;
                    }
                    SeqMatch::None => {}
                }
            }
            if self.pending_keys.is_empty() {
                break;
            }
            self.flush_pending_keys();
        }
        KeyOutcome::Nothing
    }

    fn redraw_all(&self) {
        for w in self.wins.values() {
            w.window.request_redraw();
        }
    }

    /// Typing into the open search bar: text edits the query, Enter /
    /// Shift+Enter go to the next / previous match, Escape closes it.
    /// Returns true if the key was used.
    fn search_key(&mut self, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let shift = self.modifiers.shift_key();
        let plain = !(self.modifiers.super_key() || self.modifiers.control_key());
        let Some(w) = win!(self) else { return false };
        let Some(p) = w.panes.get_mut(&w.focused) else {
            return false;
        };
        let Some(search) = &mut p.search else {
            return false;
        };
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => p.search = None,
            Key::Named(NamedKey::Enter) => {
                search.navigate(&mut p.term, !shift);
            }
            Key::Named(NamedKey::Backspace) => {
                let mut q = search.query.clone();
                q.pop();
                search.set_query(q);
            }
            _ => match event.text.as_deref() {
                Some(t) if plain && !t.chars().any(char::is_control) => {
                    let q = format!("{}{t}", search.query);
                    search.set_query(q);
                }
                // Arrows, Tab and the like do nothing while searching.
                _ => return plain,
            },
        }
        w.window.request_redraw();
        true
    }

    /// Runs an Action. Returns false if it had nothing to do (used by
    /// `performable:` bindings).
    fn perform(&mut self, event_loop: &ActiveEventLoop, action: &Action) -> bool {
        if !self.confirmed && self.user.config.confirm_close {
            let running = self.running_for(action);
            if !running.is_empty() {
                self.ask_confirm_close(action.clone(), &running);
                return true;
            }
        }
        match action {
            Action::NewSplit(dir) => return self.new_split(*dir),
            Action::CloseSurface => {
                let Some(id) = win_ref!(self).map(|w| w.focused) else {
                    return false;
                };
                self.close_pane(event_loop, id, true);
                return true;
            }
            Action::ReloadConfig => {
                self.reload_config();
                return true;
            }
            Action::NewWindow => return self.new_window(event_loop, false),
            Action::NewTab => return self.new_window(event_loop, true),
            Action::GotoTab(t) => return self.goto_tab(*t),
            Action::CloseTab(mode) => {
                let doomed = self.doomed_tabs(*mode);
                let any = !doomed.is_empty();
                for t in doomed {
                    self.close_window_undoable(event_loop, t);
                }
                return any;
            }
            Action::CloseWindow => {
                // A window with tabs closes all of them, like Ghostty.
                let Some(active) = self.active else {
                    return false;
                };
                let mut tabs = self.tabs_of(active);
                if tabs.is_empty() {
                    tabs.push(active);
                }
                for t in tabs {
                    self.close_window_undoable(event_loop, t);
                }
                return true;
            }
            Action::CloseAllWindows | Action::Quit => {
                if matches!(action, Action::Quit) {
                    // Quitting leaves core terminals running; relaunching
                    // reattaches them.
                    for w in self.wins.values() {
                        w.panes.values().for_each(|p| p.pty.keep());
                    }
                    for st in self.stash.values() {
                        st.pane.pty.keep();
                    }
                }
                if matches!(action, Action::Quit)
                    && session::enabled(&self.user.config.window_save_state)
                {
                    if let Err(e) = session::save(&self.session()) {
                        eprintln!("silk: saving windows: {e}");
                    }
                } else {
                    session::forget();
                }
                self.wins.clear();
                event_loop.exit();
                return true;
            }
            Action::GotoWindow(delta) => {
                // One entry per window, i.e. per tab group's selected tab.
                let mut groups: Vec<(Vec<WindowId>, WindowId)> = Vec::new();
                let mut ids: Vec<WindowId> = self.open_windows().map(|(id, _)| *id).collect();
                ids.sort_by_key(|id| self.wins[id].ns_id);
                for id in ids {
                    if groups.iter().any(|(g, _)| g.contains(&id)) {
                        continue;
                    }
                    let tabs = self.tabs_of(id);
                    let shown = tabs
                        .iter()
                        .copied()
                        .find(|t| self.wins[t].window.is_visible().unwrap_or(true))
                        .unwrap_or(id);
                    groups.push((if tabs.is_empty() { vec![id] } else { tabs }, shown));
                }
                let Some(active) = self.active else {
                    return false;
                };
                let n = groups.len();
                if n < 2 {
                    return false;
                }
                let cur = groups
                    .iter()
                    .position(|(g, _)| g.contains(&active))
                    .unwrap_or(0);
                let to = (cur as isize + delta).rem_euclid(n as isize) as usize;
                self.focus_window(groups[to].1);
                return true;
            }
            Action::ToggleSecureInput => {
                self.secure_input = secure_input::set(!self.secure_input);
                if let Some(bar) = &self.menu_bar {
                    bar.set_secure_input(self.secure_input);
                }
                return true;
            }
            Action::PromptTitle { window } => {
                self.ask_title(*window);
                return true;
            }
            Action::Plugin(name) => return self.run_plugin_action(name),
            Action::PluginPane(name) => return self.open_plugin_pane(event_loop, name),
            Action::CopyMode => {
                let seps = self.user.config.word_separators.clone();
                let Some(w) = win!(self) else { return false };
                let Some(p) = w.panes.get_mut(&w.focused) else {
                    return false;
                };
                p.copy = match p.copy.take() {
                    Some(_) => {
                        p.term.selection = None;
                        None
                    }
                    None => Some(engine::copymode::CopyMode::new(&p.term, &seps)),
                };
                w.window.request_redraw();
                return true;
            }
            Action::GotoPicker => {
                let places = self.places();
                if let Some(w) = win!(self) {
                    w.palette = Some(palette::Palette::goto(places));
                    w.window.request_redraw();
                }
                return true;
            }
            Action::ToggleSidebar => {
                let show = !self
                    .open_windows()
                    .any(|(id, w)| Some(*id) != self.quick && w.sidebar_cols > 0);
                let cols = self.user.config.sidebar_width.max(10) as usize;
                let quick = self.quick;
                for (id, w) in self.wins.iter_mut() {
                    if Some(*id) != quick {
                        w.sidebar_cols = if show { cols } else { 0 };
                        w.relayout();
                    }
                }
                self.sidebar_hover = None;
                if show {
                    self.refresh_core_infos();
                }
                return true;
            }
            Action::RenameSpace => {
                self.ask_space_name();
                return true;
            }
            Action::ActivateKeyTable(name) | Action::ActivateKeyTableOnce(name) => {
                let innermost = self.key_tables.last().map(|(n, _)| n.as_str());
                if !self.user.keybinds.has_table(name) || innermost == Some(name.as_str()) {
                    return false;
                }
                let once = matches!(action, Action::ActivateKeyTableOnce(_));
                self.key_tables.push((name.clone(), once));
                self.redraw_all();
                return true;
            }
            Action::DeactivateKeyTable => {
                let popped = self.key_tables.pop().is_some();
                self.redraw_all();
                return popped;
            }
            Action::DeactivateAllKeyTables => {
                let any = !self.key_tables.is_empty();
                self.key_tables.clear();
                self.redraw_all();
                return any;
            }
            Action::EndKeySequence => {
                // The key that triggered this isn't part of what's sent.
                self.flush_pending_keys();
                return true;
            }
            Action::ToggleBackgroundOpacity => {
                if self.user.config.background_opacity >= 1.0 {
                    return false;
                }
                self.opaque_override = !self.opaque_override;
                for w in self.wins.values() {
                    w.window.request_redraw();
                }
                return true;
            }
            Action::Undo => return self.undo_close(),
            Action::Redo => return self.redo_close(event_loop),
            Action::ToggleQuickTerminal => return self.toggle_quick(event_loop),
            Action::ToggleMouseReporting => {
                // For this session; reload_config brings back the file's value.
                self.user.config.mouse_reporting = !self.user.config.mouse_reporting;
                return true;
            }
            Action::CopyUrlToClipboard => {
                return match self.url_under_mouse() {
                    Some((_, _, url)) => {
                        pbcopy(&url);
                        true
                    }
                    None => false,
                };
            }
            _ => {}
        }

        let Some(w) = win!(self) else { return false };
        let area = w.area();
        let font_size = self.user.config.font_size;
        let scale = w.renderer.scale();
        // Changes that may repeat quickly (held keys) resize the grids only
        // once things settle, for the same reason as window resizes.
        let mut settle = false;
        let done = match action {
            Action::CopyToClipboard => match w
                .panes
                .get(&w.focused)
                .and_then(|p| p.term.selection_text())
            {
                Some(text) => {
                    pbcopy(&text);
                    true
                }
                None => false,
            },
            Action::PasteFromSelection => {
                let Some(text) = self.selection_clip.clone() else {
                    return false;
                };
                let Some(p) = w.focused_pane().filter(|p| !p.read_only) else {
                    return false;
                };
                paste(p, &text);
                true
            }
            Action::PasteFromClipboard => {
                let Some(text) = pbpaste() else { return false };
                let Some(p) = w.focused_pane().filter(|p| !p.read_only) else {
                    return false;
                };
                paste(p, &text);
                true
            }
            Action::SelectAll => {
                if let Some(p) = w.focused_pane() {
                    p.term.select_all();
                }
                w.window.request_redraw();
                true
            }
            Action::IncreaseFontSize(d) => {
                settle = true;
                set_font_size(w, w.renderer.font_size() + d)
            }
            Action::DecreaseFontSize(d) => {
                settle = true;
                set_font_size(w, w.renderer.font_size() - d)
            }
            Action::ResetFontSize => {
                settle = true;
                set_font_size(w, font_size)
            }
            Action::SetFontSize(v) => {
                settle = true;
                set_font_size(w, *v)
            }
            Action::ClearScreen => with_term(w, |t| t.clear_screen_and_scrollback()),
            Action::Reset => with_term(w, |t| t.reset()),
            Action::ScrollToTop => with_term(w, |t| t.scroll_to_top()),
            Action::ScrollToBottom => with_term(w, |t| t.scroll_to_bottom()),
            Action::ScrollPageUp => with_term(w, |t| t.scroll_view(t.rows() as isize)),
            Action::ScrollPageDown => with_term(w, |t| t.scroll_view(-(t.rows() as isize))),
            Action::ScrollPageLines(n) => with_term(w, |t| t.scroll_view(-(*n as isize))),
            Action::GotoSplit(target) => {
                let next = match target {
                    SplitTarget::Previous => w.layout.next(w.focused, -1),
                    SplitTarget::Next => w.layout.next(w.focused, 1),
                    SplitTarget::Dir(d) => w.layout.neighbor(w.focused, *d, area),
                };
                match next {
                    Some(id) if id != w.focused => {
                        w.set_focus(id);
                        w.zoomed = false;
                        w.relayout();
                        true
                    }
                    _ => false,
                }
            }
            Action::SwapSplit(dir) => {
                let other = w.layout.neighbor(w.focused, *dir, area);
                match other {
                    Some(other) if !w.zoomed && w.layout.swap(w.focused, other) => {
                        settle = true;
                        w.window.request_redraw();
                        true
                    }
                    _ => false,
                }
            }
            Action::ResizeSplit(dir, px) => {
                let pixels = (*px as f32 * scale).round() as usize;
                let changed = !w.zoomed && w.layout.resize(w.focused, *dir, pixels, area);
                if changed {
                    settle = true;
                    w.window.request_redraw();
                }
                changed
            }
            Action::EqualizeSplits => {
                w.layout.equalize();
                w.relayout();
                true
            }
            Action::ToggleSplitZoom => {
                if w.layout.len() < 2 {
                    return false;
                }
                w.zoomed = !w.zoomed;
                w.relayout();
                true
            }
            Action::MoveTab(delta) => macos::move_tab(&w.window, *delta),
            Action::ToggleTabOverview => {
                macos::toggle_tab_overview(&w.window);
                true
            }
            Action::MoveTabToNewWindow => macos::move_tab_to_new_window(&w.window),
            Action::ToggleMaximize => {
                macos::toggle_zoom(&w.window);
                true
            }
            Action::ToggleWindowFloatOnTop => {
                w.on_top = !w.on_top;
                w.window.set_window_level(if w.on_top {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                });
                true
            }
            Action::ToggleWindowDecorations => {
                w.window.set_decorations(!w.window.is_decorated());
                true
            }
            Action::ResetWindowSize => {
                let pad = w.renderer.padding_px() * 2;
                let cfg = &self.user.config;
                let _ = w.window.request_inner_size(PhysicalSize::new(
                    (cfg.columns as usize * w.renderer.cell_w + pad) as u32,
                    (cfg.rows as usize * w.renderer.cell_h + pad) as u32,
                ));
                true
            }
            Action::ToggleVisibility => {
                macos::toggle_app_hidden();
                true
            }
            Action::ToggleReadonly => {
                if let Some(p) = w.focused_pane() {
                    p.read_only = !p.read_only;
                }
                w.update_title();
                true
            }
            Action::SetTitle { window, title } => {
                let title = (!title.is_empty()).then(|| title.clone());
                if *window {
                    w.title_override = title;
                } else if let Some(p) = w.focused_pane() {
                    p.title_override = title;
                }
                w.update_title();
                true
            }
            Action::CopyTitleToClipboard => {
                pbcopy(&w.title());
                true
            }
            Action::OpenConfig => match config::ensure_starter_files() {
                Ok(path) => Command::new("open").arg("-t").arg(path).spawn().is_ok(),
                Err(e) => {
                    eprintln!("silk: open config: {e}");
                    false
                }
            },
            Action::ToggleFullscreen => {
                let next = match w.window.fullscreen() {
                    Some(_) => None,
                    None => Some(Fullscreen::Borderless(None)),
                };
                w.window.set_fullscreen(next);
                true
            }
            Action::Text(bytes) => {
                let Some(p) = w.focused_pane().filter(|p| !p.read_only) else {
                    return false;
                };
                p.pty.write(bytes);
                p.term.scroll_to_bottom();
                true
            }
            Action::Ignore => true,
            Action::Unbind => false,
            Action::NotYet(name) => {
                eprintln!("silk: `{name}` is not implemented yet");
                true
            }
            Action::JumpToPrompt(n) => {
                let jumped = w.focused_pane().is_some_and(|p| p.term.jump_to_prompt(*n));
                w.window.request_redraw();
                jumped
            }
            Action::ScrollToSelection => {
                let Some(p) = w.focused_pane() else {
                    return false;
                };
                let Some(sel) = p.term.selection else {
                    return false;
                };
                p.term.reveal_line(sel.head.line);
                w.window.request_redraw();
                true
            }
            Action::ScrollPageFractional(f) => with_term(w, |t| {
                t.scroll_view(-((t.rows() as f32 * f).round() as isize))
            }),
            Action::ScrollToRow(n) => with_term(w, |t| t.scroll_to_line(*n)),
            Action::AdjustSelection(adj) => {
                let moved = w
                    .focused_pane()
                    .is_some_and(|p| p.term.adjust_selection(*adj));
                w.window.request_redraw();
                moved
            }
            Action::WriteFile(what, mode) => {
                let Some(p) = w.focused_pane() else {
                    return false;
                };
                let text = match what {
                    WriteWhat::Screen => Some(p.term.screen_text()),
                    WriteWhat::Scrollback => Some(p.term.all_text()),
                    WriteWhat::Selection => p.term.selection_text(),
                };
                let Some(text) = text else { return false };
                let Some(path) = write_temp_file(*what, &text) else {
                    return false;
                };
                let path = path.to_string_lossy().into_owned();
                match mode {
                    WriteMode::Copy => pbcopy(&path),
                    WriteMode::Paste if !p.read_only => paste(p, &shell_quote(&path)),
                    WriteMode::Paste => return false,
                    WriteMode::Open => open_path(std::path::Path::new(&path), true),
                }
                true
            }
            Action::StartSearch => {
                if let Some(p) = w.focused_pane()
                    && p.search.is_none()
                {
                    p.search = Some(Search::new(String::new()));
                }
                w.window.request_redraw();
                true
            }
            Action::Search(text) => {
                let Some(p) = w.focused_pane() else {
                    return false;
                };
                if text.is_empty() {
                    p.search = None;
                } else {
                    match &mut p.search {
                        Some(s) => s.set_query(text.clone()),
                        None => p.search = Some(Search::new(text.clone())),
                    }
                }
                w.window.request_redraw();
                true
            }
            Action::SearchSelection => {
                let Some(p) = w.focused_pane() else {
                    return false;
                };
                let Some(text) = p.term.selection_text() else {
                    return false;
                };
                let query = text.lines().next().unwrap_or("").to_string();
                match &mut p.search {
                    Some(s) => s.set_query(query),
                    None => p.search = Some(Search::new(query)),
                }
                w.window.request_redraw();
                true
            }
            Action::NavigateSearch(next) => {
                let Some(p) = w.focused_pane() else {
                    return false;
                };
                let Some(search) = &mut p.search else {
                    return false;
                };
                // "next" walks up into older output, like Ghostty.
                let moved = search.navigate(&mut p.term, *next);
                w.window.request_redraw();
                moved
            }
            Action::Inspector(show) => {
                w.inspector = show.unwrap_or(!w.inspector);
                w.window.request_redraw();
                true
            }
            Action::ToggleCommandPalette => {
                w.palette = match w.palette {
                    Some(_) => None,
                    None => Some(palette::Palette::new()),
                };
                w.window.request_redraw();
                true
            }
            Action::EndSearch => {
                let ended = w.focused_pane().is_some_and(|p| p.search.take().is_some());
                w.window.request_redraw();
                ended
            }
            Action::NewSplit(_)
            | Action::CloseSurface
            | Action::ReloadConfig
            | Action::NewWindow
            | Action::NewTab
            | Action::GotoTab(_)
            | Action::CloseTab(_)
            | Action::CloseWindow
            | Action::CloseAllWindows
            | Action::Quit
            | Action::GotoWindow(_)
            | Action::ToggleSecureInput
            | Action::PromptTitle { .. }
            | Action::ToggleSidebar
            | Action::GotoPicker
            | Action::CopyMode
            | Action::Plugin(_)
            | Action::PluginPane(_)
            | Action::RenameSpace
            | Action::ToggleMouseReporting
            | Action::CopyUrlToClipboard
            | Action::Undo
            | Action::ActivateKeyTable(_)
            | Action::ActivateKeyTableOnce(_)
            | Action::DeactivateKeyTable
            | Action::DeactivateAllKeyTables
            | Action::EndKeySequence
            | Action::ToggleBackgroundOpacity
            | Action::Redo
            | Action::ToggleQuickTerminal => unreachable!("handled above"),
        };
        if settle {
            self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
        }
        done
    }

    /// (Re)registers `global:` keybinds as system-wide hotkeys.
    fn register_globals(&mut self) {
        let globals = self.user.keybinds.globals();
        let triggers: Vec<_> = globals.iter().map(|(t, _)| t.clone()).collect();
        self.global_actions = globals.into_iter().map(|(_, b)| b.action).collect();
        let proxy = self.proxy.clone();
        let failed = macos::hotkeys::register(&triggers, move |i| {
            let _ = proxy.send_event(UserEvent::GlobalKey(i));
        });
        for t in failed {
            eprintln!("silk: global keybind `{t}` could not be registered");
        }
    }

    fn install_menu_bar(&mut self) {
        let themes = config::list_themes(&config::config_dir());
        let bar = menu::MenuBar::build(&self.user.keybinds, &themes, &self.theme_name);
        bar.install();
        bar.set_secure_input(self.secure_input);
        self.menu_bar = Some(bar);
    }

    fn on_right_click(&mut self) {
        // A menu swallows mouse events; don't let an old drag continue.
        self.drag = None;
        let Some(w) = win!(self) else { return };
        let Some((id, _)) = w.pane_at(self.mouse.x, self.mouse.y) else {
            return;
        };
        if id != w.focused {
            w.set_focus(id);
            w.window.request_redraw();
        }
        let Some(p) = w.panes.get(&id) else { return };
        let state = menu::ContextState {
            has_selection: p.term.selection.is_some(),
            read_only: p.read_only,
            panes: w.layout.len(),
            zoomed: w.zoomed,
        };
        let (context, commands) = menu::context_menu(&self.user.keybinds, &state);
        self.context_commands = commands;
        let window = w.window.clone();
        // Blocks until the menu closes; the choice comes back as UserEvent::Menu.
        menu::show_context_menu(&context, &window);
    }

    fn on_menu(&mut self, event_loop: &ActiveEventLoop, id: &muda::MenuId) {
        let command = self
            .menu_bar
            .as_ref()
            .and_then(|b| b.commands.get(id))
            .or_else(|| self.context_commands.get(id))
            .cloned();
        let Some(command) = command else { return };
        match command {
            menu::Command::Action(action) => {
                self.perform(event_loop, &action);
            }
            menu::Command::Theme(name) => {
                let dir = config::config_dir();
                self.user.theme = config::theme_with_overrides(&dir, &self.user.config, &name);
                self.theme_name = name;
                if let Some(bar) = &self.menu_bar {
                    bar.set_theme(&self.theme_name);
                }
                for w in self.wins.values() {
                    w.window.request_redraw();
                }
            }
            menu::Command::ToggleReadOnly => {
                self.perform(event_loop, &Action::ToggleReadonly);
            }
            menu::Command::RenameTerminal => self.ask_title(false),
            menu::Command::RenameTab => self.ask_title(true),
            menu::Command::ToggleSecureInput => {
                self.perform(event_loop, &Action::ToggleSecureInput);
            }
            menu::Command::OpenConfigFolder => match config::ensure_starter_files() {
                Ok(_) => open_path(&config::config_dir(), false),
                Err(e) => eprintln!("silk: config folder: {e}"),
            },
            menu::Command::ShowAllOptions => {
                show_text_file("silk-config-reference.toml", config::DEFAULT_CONFIG);
            }
            menu::Command::ShowKeybinds => {
                let mut text = String::from(
                    "# Silk keyboard shortcuts (Ghostty syntax).\n# Change them in ~/.config/silk/keybinds.\n\n",
                );
                for (trigger, action) in self.user.keybinds.entries() {
                    text.push_str(&format!("keybind = {trigger}={action}\n"));
                }
                show_text_file("silk-keybinds.txt", &text);
            }
        }
    }

    /// Asks for a new title in a small dialog (off the main thread, so the
    /// terminal keeps running), then sends it back as UserEvent::SetTitle.
    /// `window`: the tab/window title instead of the pane's.
    /// Asks for this space's name in the palette.
    fn ask_space_name(&mut self) {
        let Some(id) = self.active else { return };
        let current = self
            .tabs_of(id)
            .iter()
            .chain([&id])
            .find_map(|g| self.wins.get(g)?.space_name.clone())
            .unwrap_or_default();
        if let Some(w) = win!(self) {
            w.palette = Some(palette::Palette::asking(
                "Space name (empty = its folder)".into(),
                current,
                palette::Answer::SpaceName,
            ));
            w.window.request_redraw();
        }
    }

    /// Asks for a pane's (or the tab's) title in the palette.
    fn ask_title(&mut self, window: bool) {
        let Some(w) = win!(self) else { return };
        let id = w.focused;
        let current = if window {
            w.title_override.clone().unwrap_or_default()
        } else {
            w.panes
                .get(&id)
                .and_then(|p| p.title_override.clone())
                .unwrap_or_default()
        };
        let label = if window {
            "Tab title (empty = automatic)"
        } else {
            "Terminal title (empty = automatic)"
        };
        w.palette = Some(palette::Palette::asking(
            label.into(),
            current,
            palette::Answer::Title { pane: id, window },
        ));
        w.window.request_redraw();
    }

    /// The text typed for a palette question.
    fn answer(&mut self, then: palette::Answer, text: String) {
        let text = text.trim().to_string();
        let value = (!text.is_empty()).then_some(text);
        let event = match then {
            palette::Answer::Title { pane, window } => UserEvent::SetTitle(pane, window, value),
            palette::Answer::SpaceName => match self.active {
                Some(id) => UserEvent::SetSpaceName(id, value),
                None => return,
            },
        };
        let _ = self.proxy.send_event(event);
    }

    fn reload_config(&mut self) {
        self.user = UserLayer::load();
        self.palette_entries = palette::with_plugins();
        self.theme_name = self.user.config.theme.clone();
        self.install_menu_bar();
        self.register_globals();
        let cfg = &self.user.config;
        for w in self.wins.values_mut() {
            match make_renderer(cfg, w.window.scale_factor() as f32) {
                Ok(r) => w.renderer = r,
                Err(e) => eprintln!("silk: reload font: {e}"),
            }
            w.relayout();
        }
    }

    /// The cell under the mouse in `pane` (clamped to that pane).
    fn point_in(&self, pane: PaneId) -> Option<Point> {
        let (col, row) = self.cell_in(pane)?;
        let p = win_ref!(self)?.panes.get(&pane)?;
        Some(Point {
            line: p.term.view_to_line(row),
            col,
        })
    }

    /// Screen cell (column, row) under the mouse in `pane`.
    fn cell_in(&self, pane: PaneId) -> Option<(usize, usize)> {
        let w = win_ref!(self)?;
        let rect = w.rect_of(pane)?;
        let p = w.panes.get(&pane)?;
        Some(w.renderer.cell_at(
            self.mouse.x - rect.x as f64,
            self.mouse.y - rect.y as f64,
            p.term.cols(),
            p.term.rows(),
        ))
    }

    /// The link under the mouse: pane, where it is, URL.
    fn url_under_mouse(&self) -> Option<(PaneId, Span, String)> {
        let w = win_ref!(self)?;
        let (id, _) = w.pane_at(self.mouse.x, self.mouse.y)?;
        let point = self.point_in(id)?;
        let (url, span) = search::url_at(&w.panes.get(&id)?.term, point)?;
        Some((id, span, url))
    }

    /// Cmd held over a link: underline it and show a hand pointer.
    fn update_hover_link(&mut self) {
        let want = self.modifiers.super_key() && self.user.config.link_url;
        let link = if want { self.url_under_mouse() } else { None };
        let changed = link.as_ref().map(|(p, s, _)| (*p, *s))
            != self.hover_link.as_ref().map(|(p, s, _)| (*p, *s));
        if !changed {
            return;
        }
        self.hover_link = link;
        if let Some(w) = win_ref!(self) {
            w.window.set_cursor(if self.hover_link.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Text
            });
            w.window.request_redraw();
        }
    }

    /// Sends a mouse event to the app in the pane under the mouse if it
    /// asked for mouse events (vim, htop, tmux...). Shift bypasses this so
    /// text can still be selected, like in Ghostty. Returns true if sent.
    fn report_mouse(&mut self, button: u8, action: MouseAction) -> bool {
        if !self.user.config.mouse_reporting || self.modifiers.shift_key() {
            return false;
        }
        let mods = input::mods_bits(self.modifiers);
        let Some(w) = win_ref!(self) else {
            return false;
        };
        // A drag keeps reporting to the pane it started in.
        let id = match action {
            MouseAction::Press => w.pane_at(self.mouse.x, self.mouse.y).map(|(id, _)| id),
            _ if self.mouse_held.is_some() => Some(w.focused),
            _ => w.pane_at(self.mouse.x, self.mouse.y).map(|(id, _)| id),
        };
        let Some(id) = id else { return false };
        let Some(p) = w.panes.get(&id) else {
            return false;
        };
        let mode = p.term.mouse_mode;
        let wheel = button >= mouse_button::WHEEL_UP;
        let wanted = match (mode, action) {
            (MouseMode::Off, _) => false,
            (MouseMode::X10, MouseAction::Press) => !wheel,
            (MouseMode::X10, _) => false,
            (_, MouseAction::Press | MouseAction::Release) => true,
            (MouseMode::Normal, MouseAction::Motion) => false,
            (MouseMode::Button, MouseAction::Motion) => button != mouse_button::NONE,
            (MouseMode::Any, MouseAction::Motion) => true,
        };
        if !wanted {
            // The app has the mouse but not this event: still swallow it.
            return mode != MouseMode::Off;
        }
        let sgr = p.term.mouse_sgr;
        let Some((col, row)) = self.cell_in(id) else {
            return false;
        };
        if action == MouseAction::Motion {
            if self.last_motion == Some((col, row)) {
                return true;
            }
            self.last_motion = Some((col, row));
        }
        let Some(bytes) = input::encode_mouse(button, action, col, row, mods, sgr) else {
            return true;
        };
        if let Some(p) = win!(self).and_then(|w| w.panes.get_mut(&id)) {
            p.pty.write(&bytes);
        }
        true
    }

    fn on_mouse_press(&mut self) {
        let Some(w) = win!(self) else { return };
        let Some((id, _)) = w.pane_at(self.mouse.x, self.mouse.y) else {
            return;
        };
        if id != w.focused {
            w.set_focus(id);
        }
        // Cmd+click opens a link.
        if self.modifiers.super_key()
            && self.user.config.link_url
            && let Some((_, _, url)) = self.url_under_mouse()
        {
            if let Err(e) = Command::new("open").arg(&url).spawn() {
                eprintln!("silk: open {url}: {e}");
            }
            return;
        }
        if self.report_mouse(mouse_button::LEFT, MouseAction::Press) {
            self.mouse_held = Some(mouse_button::LEFT);
            return;
        }
        let Some(point) = self.point_in(id) else {
            return;
        };
        // Shift+click extends the selection to here (and keeps dragging).
        if self.modifiers.shift_key()
            && let Some(w) = win!(self)
            && let Some(p) = w.panes.get_mut(&id)
            && let Some(sel) = &mut p.term.selection
        {
            sel.head = point;
            self.drag = Some((id, sel.anchor));
            w.window.request_redraw();
            return;
        }
        let now = Instant::now();
        let cell = (point.line, point.col);
        let count = match self.last_click {
            Some(c) if c.pane == id && c.cell == cell && now - c.at < MULTI_CLICK => {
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

        let separators = self.user.config.word_separators.clone();
        let copy_on_select = self.user.config.copy_on_select;
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        match count {
            1 => {
                p.term.selection = None;
                self.drag = Some((id, point));
            }
            2 => p.term.select_word(point, &separators),
            _ => p.term.select_line(point),
        }
        if count > 1
            && let Some(text) = p.term.selection_text()
        {
            if copy_on_select {
                pbcopy(&text);
            }
            self.selection_clip = Some(text);
        }
        w.window.request_redraw();
    }

    /// Middle and right buttons when an app has the mouse. True if sent.
    fn on_other_button(&mut self, button: u8, pressed: bool) -> bool {
        if pressed {
            let sent = self.report_mouse(button, MouseAction::Press);
            if sent {
                self.mouse_held = Some(button);
            }
            sent
        } else if self.mouse_held == Some(button) {
            self.mouse_held = None;
            self.report_mouse(button, MouseAction::Release)
        } else {
            false
        }
    }

    fn on_mouse_release(&mut self) {
        if self.mouse_held == Some(mouse_button::LEFT) {
            self.report_mouse(mouse_button::LEFT, MouseAction::Release);
            self.mouse_held = None;
            return;
        }
        let Some((id, _)) = self.drag.take() else {
            return;
        };
        let text = win_ref!(self)
            .and_then(|w| w.panes.get(&id))
            .and_then(|p| p.term.selection_text());
        if let Some(text) = text {
            if self.user.config.copy_on_select {
                pbcopy(&text);
            }
            self.selection_clip = Some(text);
        }
    }

    /// The mouse is on the sidebar's right edge (a few points either side).
    fn over_sidebar_edge(&self) -> bool {
        let Some(w) = win_ref!(self) else {
            return false;
        };
        let Some(side) = w.sidebar_rect() else {
            return false;
        };
        let grab = 4.0 * w.renderer.scale() as f64;
        let edge = (side.x + side.w) as f64;
        (self.mouse.x - edge).abs() <= grab && self.mouse.y >= side.y as f64
    }

    /// The split divider under the mouse: (index, vertical bar).
    fn divider_under_mouse(&self) -> Option<(usize, bool)> {
        let w = win_ref!(self)?;
        if w.zoomed {
            return None;
        }
        let grab = 3.0 * w.renderer.scale() as f64;
        w.layout
            .divider_at(w.area(), self.mouse.x, self.mouse.y, grab)
    }

    /// Sets the sidebar width from the mouse while dragging its edge. The
    /// width is for this session (every window), like a View menu choice.
    fn drag_sidebar(&mut self) {
        let Some(w) = win_ref!(self) else { return };
        let cell = w.renderer.cell_w.max(1) as f64;
        let pad = w.renderer.padding_px().max(w.renderer.cell_w / 2) as f64;
        let max = (w.window.inner_size().width as f64 / cell / 2.0).max(10.0);
        let cols = ((self.mouse.x - pad) / cell).round().clamp(10.0, max) as usize;
        if cols == w.sidebar_cols {
            return;
        }
        self.user.config.sidebar_width = cols as u16;
        let quick = self.quick;
        for (id, w) in self.wins.iter_mut() {
            if Some(*id) != quick && w.sidebar_cols > 0 {
                w.sidebar_cols = cols;
                w.window.request_redraw();
            }
        }
        // Grids follow once the drag settles (as with window resizes).
        self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
    }

    /// Sidebar row under the mouse (None = not over the sidebar).
    fn sidebar_row_at(&self) -> Option<Option<usize>> {
        let w = win_ref!(self)?;
        let side = w.sidebar_rect()?;
        if !side.contains(self.mouse.x, self.mouse.y) {
            return None;
        }
        let pad = w.renderer.padding_px().max(w.renderer.cell_w / 2) as f64;
        let y = self.mouse.y - side.y as f64 - pad;
        Some((y >= 0.0).then(|| (y / w.renderer.cell_h as f64) as usize))
    }

    /// For a press over the sidebar: Some(what the row does). None = the
    /// press isn't over the sidebar.
    fn sidebar_row_click(&self) -> Option<Option<sidebar::Click<WindowId, PaneId>>> {
        let row = self.sidebar_row_at()?;
        let clicks = self.active.and_then(|id| self.sidebar_clicks.get(&id));
        Some(row.and_then(|r| clicks?.get(r)?.clone()))
    }

    fn on_mouse_move(&mut self, position: PhysicalPosition<f64>) {
        self.mouse = position;
        if let Some(w) = win_ref!(self) {
            w.window.set_cursor_visible(true);
        }
        if self.sidebar_drag {
            self.drag_sidebar();
            return;
        }
        if let Some(index) = self.split_drag {
            let (x, y) = (self.mouse.x, self.mouse.y);
            if let Some(w) = win!(self) {
                let area = w.area();
                if w.layout.drag_divider(index, area, x, y) {
                    w.window.request_redraw();
                }
            }
            self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
            return;
        }
        // Not while selecting or reporting a drag to a program.
        let busy = self.drag.is_some() || self.mouse_held.is_some();
        let want = if busy {
            None
        } else if self.over_sidebar_edge() {
            Some(CursorIcon::ColResize)
        } else {
            self.divider_under_mouse().map(|(_, vertical)| {
                if vertical {
                    CursorIcon::ColResize
                } else {
                    CursorIcon::RowResize
                }
            })
        };
        if want != self.resize_cursor {
            self.resize_cursor = want;
            if let Some(w) = win_ref!(self) {
                w.window.set_cursor(want.unwrap_or(CursorIcon::Text));
            }
        }
        if want.is_some() {
            return;
        }
        let hover = self.sidebar_row_at().flatten();
        if hover != self.sidebar_hover {
            self.sidebar_hover = hover;
            if let Some(w) = win_ref!(self) {
                w.window.request_redraw();
            }
        }
        if self.drag.is_none() && self.sidebar_row_at().is_some() {
            return;
        }
        self.update_hover_link();
        let button = self.mouse_held.unwrap_or(mouse_button::NONE);
        if self.drag.is_none() && self.report_mouse(button, MouseAction::Motion) {
            return;
        }
        let Some((id, anchor)) = self.drag else {
            return;
        };
        let Some(head) = self.point_in(id) else {
            return;
        };
        let Some(w) = win!(self) else { return };
        if let Some(p) = w.panes.get_mut(&id) {
            // A click (or jitter inside one cell) selects nothing.
            p.term.selection = (head != anchor).then_some(Selection { anchor, head });
        }
        w.window.request_redraw();
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let Some(w) = win!(self) else { return };
        let Some((id, _)) = w.pane_at(self.mouse.x, self.mouse.y) else {
            return;
        };
        let cell_h = w.renderer.cell_h as f64;
        let speed = self.user.config.mouse_scroll_multiplier.clamp(0.01, 100.0);
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => {
                self.scroll_pixels += y as f64 * 3.0 * speed * cell_h;
                let whole = (self.scroll_pixels / cell_h).trunc();
                self.scroll_pixels -= whole * cell_h;
                whole as isize
            }
            MouseScrollDelta::PixelDelta(p) => {
                self.scroll_pixels += p.y * speed;
                let whole = (self.scroll_pixels / cell_h).trunc();
                self.scroll_pixels -= whole * cell_h;
                whole as isize
            }
        };
        if lines == 0 {
            return;
        }
        let wheel = if lines > 0 {
            mouse_button::WHEEL_UP
        } else {
            mouse_button::WHEEL_DOWN
        };
        if self.report_mouse(wheel, MouseAction::Press) {
            for _ in 1..lines.unsigned_abs() {
                self.report_mouse(wheel, MouseAction::Press);
            }
            return;
        }
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        if p.term.alt_active() {
            // Full-screen apps (less, vim) get arrow keys instead.
            let key: &[u8] = match (lines > 0, p.term.app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            for _ in 0..lines.unsigned_abs() {
                p.pty.write(key);
            }
        } else {
            p.term.scroll_view(lines);
            w.window.request_redraw();
        }
    }
}

/// Applies at once visually; the grids follow when the resize settles.
/// A renderer for this config (font, size, padding, cell adjustments).
fn make_renderer(cfg: &config::Config, scale: f32) -> Result<Renderer, String> {
    let mut r = Renderer::new(&cfg.font_family, cfg.font_size, cfg.padding, scale)?;
    let adjust = |name: &str, v: &str| {
        engine::render::CellAdjust::parse(v).unwrap_or_else(|e| {
            eprintln!("silk: {name}: {e}");
            Default::default()
        })
    };
    r.set_cell_adjust(
        adjust("adjust_cell_width", &cfg.adjust_cell_width),
        adjust("adjust_cell_height", &cfg.adjust_cell_height),
    );
    Ok(r)
}

fn set_font_size(w: &mut Win, size: f32) -> bool {
    w.renderer.set_font_size(size);
    w.window.request_redraw();
    true
}

fn with_term(w: &mut Win, f: impl FnOnce(&mut Term)) -> bool {
    let Some(p) = w.focused_pane() else {
        return false;
    };
    f(&mut p.term);
    w.window.request_redraw();
    true
}

fn paste(p: &mut Pane, text: &str) {
    // Newlines become Enter; strip a nested "end paste" marker so pasted
    // text can't break out of bracketed paste.
    let text = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .replace("\x1b[201~", "");
    if p.term.bracketed_paste {
        p.pty.write(b"\x1b[200~");
        p.pty.write(text.as_bytes());
        p.pty.write(b"\x1b[201~");
    } else {
        p.pty.write(text.as_bytes());
    }
    p.term.scroll_to_bottom();
}

/// macOS Secure Keyboard Entry: other apps can't read keystrokes while on.
mod secure_input {
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn EnableSecureEventInput() -> i32;
        fn DisableSecureEventInput() -> i32;
        fn IsSecureEventInputEnabled() -> u8;
    }

    /// Turns it on/off and returns the real state afterwards.
    pub fn set(on: bool) -> bool {
        // SAFETY: plain Carbon calls without arguments.
        unsafe {
            if on {
                EnableSecureEventInput();
            } else {
                DisableSecureEventInput();
            }
            IsSecureEventInputEnabled() != 0
        }
    }
}

fn open_path(path: &std::path::Path, as_text: bool) {
    let mut cmd = Command::new("open");
    if as_text {
        cmd.arg("-t");
    }
    if let Err(e) = cmd.arg(path).spawn() {
        eprintln!("silk: open {}: {e}", path.display());
    }
}

/// Writes `text` to a cache file and opens it in the default text editor.
fn show_text_file(name: &str, text: &str) {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("silk");
    let path = dir.join(name);
    match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)) {
        Ok(()) => open_path(&path, true),
        Err(e) => eprintln!("silk: {}: {e}", path.display()),
    }
}
fn pbcopy(text: &str) {
    match Command::new("pbcopy").stdin(Stdio::piped()).spawn() {
        Ok(mut child) => {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
        Err(e) => eprintln!("silk: pbcopy: {e}"),
    }
}

/// Writes text for `write_*_file` to a new file in the cache folder.
fn write_temp_file(what: WriteWhat, text: &str) -> Option<PathBuf> {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("silk")
        .join("files");
    let name = match what {
        WriteWhat::Screen => "screen",
        WriteWhat::Scrollback => "scrollback",
        WriteWhat::Selection => "selection",
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path = dir.join(format!("{name}-{stamp}.txt"));
    match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)) {
        Ok(()) => Some(path),
        Err(e) => {
            eprintln!("silk: {}: {e}", path.display());
            None
        }
    }
}

/// Single-quotes a path for the shell when it needs it.
fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+~".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// A macOS notification (OSC 9 / 777, agents). Only from Silk.app; run
/// unbundled, the Dock bounce (request_user_attention) is all you get.
fn notify(title: &str, body: &str) {
    if !macos::notify(title, body) {
        eprintln!("silk: notification (needs Silk.app): {title}: {body}");
    }
}

fn pbpaste() -> Option<String> {
    let out = Command::new("pbpaste").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.is_empty() { None } else { Some(text) }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.wins.is_empty() {
            return;
        }
        let restored = session::enabled(&self.user.config.window_save_state)
            .then(session::take)
            .flatten()
            .is_some_and(|s| self.restore_session(event_loop, s));
        let cwd = self.user.config.start_dir();
        let opened = if restored {
            Ok(())
        } else {
            self.open_window(event_loop, cwd, None, None).map(|_| ())
        };
        match opened {
            Ok(_) => {
                self.theme_name = self.user.config.theme.clone();
                self.install_menu_bar();
                self.register_globals();
            }
            Err(e) => {
                eprintln!("silk: {e}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::PtyOutput(id, bytes) => self.on_pty_output(id, &bytes),
            UserEvent::PtyExited(id) => self.close_pane(event_loop, id, false),
            UserEvent::Menu(id) => {
                // Menu commands go to the window the user was typing in.
                self.active = self.key_win.or(self.active);
                self.on_menu(event_loop, &id);
            }
            UserEvent::ConfirmClose(wid, action) => {
                if self.wins.contains_key(&wid) {
                    self.active = Some(wid);
                    self.confirmed = true;
                    self.perform(event_loop, &action);
                    self.confirmed = false;
                }
            }
            UserEvent::Core(ev) => self.on_core_event(&ev),
            UserEvent::SetSpaceName(id, name) => {
                let mut group = self.tabs_of(id);
                group.push(id);
                for g in group {
                    if let Some(w) = self.wins.get_mut(&g) {
                        w.space_name = name.clone();
                        w.window.request_redraw();
                    }
                }
                self.redraw_all();
            }
            UserEvent::CoreResize(id, cols, rows) => {
                if let Some(st) = self.stash.get_mut(&id) {
                    st.pane.term.resize(cols, rows);
                } else if self.activate_pane_window(id)
                    && let Some(w) = win!(self)
                    && let Some(p) = w.panes.get_mut(&id)
                {
                    p.term.resize(cols, rows);
                    w.window.request_redraw();
                }
            }
            UserEvent::CoreGone => {
                eprintln!("silk: lost the connection to the core");
                self.core = None;
            }
            UserEvent::GlobalKey(i) => {
                self.active = self.key_win.or(self.active);
                if let Some(action) = self.global_actions.get(i as usize).cloned() {
                    self.perform(event_loop, &action);
                }
            }
            UserEvent::SetTitle(id, window, title) => {
                if self.activate_pane_window(id)
                    && let Some(w) = win!(self)
                {
                    if window {
                        w.title_override = title;
                    } else if let Some(p) = w.panes.get_mut(&id) {
                        p.title_override = title;
                    }
                    w.update_title();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.wins.contains_key(&id) {
            return;
        }
        self.active = Some(id);
        match event {
            WindowEvent::CloseRequested => {
                // The red button closes this tab (asking first if needed).
                self.perform(event_loop, &Action::CloseTab(CloseTabMode::This));
            }
            WindowEvent::Resized(_) => {
                self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
                if let Some(w) = win_ref!(self) {
                    w.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(w) = win!(self) {
                    w.renderer.set_scale(scale_factor as f32);
                    w.relayout();
                }
            }
            WindowEvent::Focused(focused) => {
                if focused {
                    self.key_win = Some(id);
                } else if self.quick == Some(id) {
                    // Like Ghostty's quick-terminal-autohide. Only after it
                    // really had focus: a new window may report a focus loss
                    // before it is ever shown.
                    if let Some(w) = self.wins.get(&id)
                        && w.has_focus
                    {
                        w.window.set_visible(false);
                    }
                    self.drag = None;
                } else {
                    // The button release may go to another app.
                    self.drag = None;
                }
                if let Some(w) = win!(self) {
                    w.has_focus = focused;
                    if let Some(p) = w.panes.get_mut(&w.focused) {
                        send_focus(p, focused);
                    }
                    if focused {
                        w.mark_seen(w.focused);
                    }
                    w.window.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
                self.update_hover_link();
            }
            WindowEvent::KeyboardInput { event, .. } => self.on_key(event_loop, &event),
            WindowEvent::CursorMoved { position, .. } => self.on_mouse_move(position),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Right,
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                if !self.on_other_button(mouse_button::RIGHT, pressed) && pressed {
                    self.on_right_click();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Middle,
                ..
            } => {
                self.on_other_button(mouse_button::MIDDLE, state == ElementState::Pressed);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => {
                    if self.over_sidebar_edge() {
                        self.sidebar_drag = true;
                    } else if let Some((index, _)) = self.divider_under_mouse() {
                        self.split_drag = Some(index);
                    } else if let Some(click) = self.sidebar_row_click() {
                        if let Some(click) = click {
                            self.sidebar_click(event_loop, click);
                        }
                    } else {
                        self.on_mouse_press();
                    }
                }
                ElementState::Released if self.sidebar_drag || self.split_drag.is_some() => {
                    self.sidebar_drag = false;
                    self.split_drag = None;
                    self.resize_deadline = Some(Instant::now());
                }
                ElementState::Released => self.on_mouse_release(),
            },
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::RedrawRequested => self.draw(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Keep the Edit menu's check mark in step with the focused pane.
        if let (Some(bar), Some(w)) = (
            &self.menu_bar,
            self.key_win.and_then(|id| self.wins.get(&id)),
        ) {
            bar.set_read_only(w.panes.get(&w.focused).is_some_and(|p| p.read_only));
        }
        let now = Instant::now();
        if self.resize_deadline.is_some_and(|d| now >= d) {
            self.resize_deadline = None;
            for w in self.wins.values_mut() {
                w.relayout();
            }
        }
        // Cursor blink: only the key window's focused pane blinks.
        let blinking = self.blinking_window();
        if let Some(id) = blinking {
            if now >= self.blink_at {
                self.blink_off = !self.blink_off;
                self.blink_at = now + BLINK;
                if let Some(w) = self.wins.get(&id) {
                    w.window.request_redraw();
                }
            }
        } else if self.blink_off {
            self.blink_off = false;
        }
        let expiry = self.expire_undo(now);
        // The sidebar's view of the core: on events, and every few seconds
        // while shown (folders change without events).
        let sidebar_shown = self.wins.values().any(|w| w.sidebar_cols > 0);
        if self.core.is_some() && sidebar_shown {
            if self.core_refresh_at.is_some_and(|t| now >= t) {
                self.refresh_core_infos();
                self.core_refresh_at = None;
            }
            if self.core_refresh_at.is_none() {
                self.core_refresh_at = Some(now + Duration::from_secs(3));
            }
        }
        let wake = [
            self.resize_deadline,
            blinking.map(|_| self.blink_at),
            expiry,
            self.core_refresh_at.filter(|_| sidebar_shown),
        ]
        .into_iter()
        .flatten()
        .min();
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

const HELP: &str = "Silk: a terminal for macOS

Usage: silk [command]

Commands:
  +list-themes   show built-in and your themes
  +list-fonts    show monospace fonts you can use in font_family
  +show-config   print the default config.toml with all options
  +version       print the version
  --help         this text

  run, ls, read, send, wait, attach...   terminals that keep running
                 (silk --help shows them all)

Config: ~/.config/silk/ (Cmd+, in Silk creates and opens it)";

/// Handles `silk +something`. Returns true if Silk should exit after it.
fn run_cli(args: &[String]) -> bool {
    let Some(cmd) = args.first() else {
        return false;
    };
    match cmd.as_str() {
        "+list-themes" => {
            let current = UserLayer::load().config.theme;
            for name in config::list_themes(&config::config_dir()) {
                let mark = if name == current { "  (current)" } else { "" };
                println!("{name}{mark}");
            }
        }
        "+list-fonts" => engine::fonts::list_monospace()
            .iter()
            .for_each(|f| println!("{f}")),
        "+show-config" => print!("{}", config::DEFAULT_CONFIG),
        "+version" | "--version" | "-V" => println!("silk {}", env!("CARGO_PKG_VERSION")),
        "--help" | "-h" | "+help" => println!("{HELP}\n\n{}", daemon::cli::HELP),
        other => {
            eprintln!("silk: unknown command `{other}`\n\n{HELP}");
            std::process::exit(2);
        }
    }
    true
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = daemon::cli::run(&args) {
        std::process::exit(code);
    }
    if run_cli(&args) {
        return;
    }

    // Silk installs its own menu bar (see menu.rs) instead of winit's.
    let event_loop = match EventLoop::<UserEvent>::with_user_event()
        .with_default_menu(false)
        .build()
    {
        Ok(l) => l,
        Err(e) => {
            eprintln!("silk: event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = std::sync::Mutex::new(event_loop.create_proxy());
    muda::MenuEvent::set_event_handler(Some(move |event: muda::MenuEvent| {
        if let Ok(p) = proxy.lock() {
            let _ = p.send_event(UserEvent::Menu(event.id));
        }
    }));
    let mut app = App::new(event_loop.create_proxy());
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("silk: {e}");
        std::process::exit(1);
    }
}
