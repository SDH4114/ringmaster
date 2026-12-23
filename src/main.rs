//! Ringmaster: a terminal for macOS. This file is the glue between the window
//! (winit), the core (`engine`) and the user layer (`config`).

mod activity;
mod agents;
mod agenttask;
mod appview;
mod archive;
mod backend;
mod branchname;
mod browser;
#[cfg(not(target_os = "macos"))]
#[path = "linux/cg.rs"]
mod cg;
mod chat;
mod checkpoint;
mod chrome;
mod config;
mod conflicts;
mod cut;
mod daemon;
mod diagram;
mod dictation;
mod dock;
mod editor;
mod engine;
mod extensions;
#[cfg(not(target_os = "macos"))]
#[path = "linux/fc.rs"]
mod fc;
mod filebrowser;
mod gitreview;
#[cfg(target_os = "macos")]
mod glass;
mod goto;
mod helpers;
mod icons;
mod importer;
mod machines;
mod markdown;
mod menu;
#[cfg(target_os = "macos")]
mod metal;
mod motion;
#[cfg(not(target_os = "macos"))]
#[path = "linux/muda.rs"]
mod muda;
// The platform: AppKit on macOS, freedesktop tools on Linux.
mod notice;
mod openin;
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "linux/os.rs")]
mod os;
mod palette;
mod panels;
mod popup;
mod pr;
#[cfg(target_os = "macos")]
mod present;
mod presets;
mod procs;
mod profiles;
mod projects;
mod projectsetup;
mod quickcmd;
mod rename;
mod review;
mod schedules;
mod session;
mod settings;
mod shortcuts;
mod sidebar;
mod snapshots;
mod sound;
mod spaceform;
mod spending;
#[cfg_attr(not(target_os = "macos"), path = "linux/symbols.rs")]
mod symbols;
mod tabstatus;
mod taskfolder;
mod tips;
mod tools;
mod top;
mod trees;
mod tui;
#[cfg_attr(not(target_os = "macos"), path = "linux/uifont.rs")]
mod uifont;
mod update;
mod usage;
mod viewer;
#[cfg_attr(not(target_os = "macos"), path = "linux/webview.rs")]
mod webview;
mod wgpu_gpu;
mod workspace;
mod worktree;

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

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
include!("files_ui.rs");
include!("workspace_ui.rs");
include!("browser_ui.rs");
include!("chat_ui.rs");
include!("goto_ui.rs");
include!("shortcuts_ui.rs");
include!("send_ui.rs");
include!("clean_ui.rs");
include!("dictation_ui.rs");
include!("picture_ui.rs");
include!("limit_ui.rs");
include!("tools_ui.rs");

use backend::Backend;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState};
#[cfg(target_os = "macos")]
use winit::platform::macos::{EventLoopBuilderExtMacOS, WindowAttributesExtMacOS};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId, WindowLevel};

use config::UserLayer;
use engine::action::{Action, CloseTabMode, SplitTarget, TabTarget, WriteMode, WriteWhat};
use engine::grid::{MouseMode, Point, Request, SelectBy, Term};
use engine::input::{self, KeyInput, MouseAction, mouse_button};
use engine::layout::{Layout, PaneId, Rect, Tree};
use engine::parser::Parser;
use engine::pty::Pty;
use engine::render::{DrawOptions, Frame, Renderer};
use engine::search::{self, Span};
use engine::shell::{self, ShellOptions};

/// Wait this long after the last window resize before resizing the grids.
/// During live resizing (and the full-screen animation) the size changes
/// many times a second; resizing the shell each time makes it redraw its
/// prompt for a width that is already gone, which leaves copies behind.
/// How long a typed-ahead command waits for the shell's first prompt
/// before it is sent anyway (shells without integration never mark one).
const TYPE_WAIT: Duration = Duration::from_secs(3);

const RESIZE_SETTLE: Duration = Duration::from_millis(60);
/// How long a restored window waits before going full screen.
const FULLSCREEN_DELAY: Duration = Duration::from_millis(500);
/// Half a cursor blink period.
const BLINK: Duration = Duration::from_millis(600);
/// Max time between clicks of a double/triple click.
/// Double/triple click window when the system's can't be read.
const MULTI_CLICK: Duration = Duration::from_millis(500);
/// Autoscroll pace while a selection is dragged past a pane's edge.
const SEL_SCROLL: Duration = Duration::from_millis(50);

/// The system's double-click interval (System Settings > Mouse), as in
/// every macOS text view.
fn multi_click() -> Duration {
    os::double_click_interval()
        .filter(|s| *s > 0.05 && *s < 5.0)
        .map_or(MULTI_CLICK, Duration::from_secs_f64)
}

/// Folders spaces were made in from the New Space window, newest first.
fn recent_folders_path() -> std::path::PathBuf {
    session::state_dir().join("recent-folders.txt")
}

/// How long after new output an agent's screen is looked at for a
/// permission dialog (output comes in pieces; one look per burst).
const DIALOG_CHECK: Duration = Duration::from_millis(200);

/// Advance only an active animation. Other events must neither defer its
/// next frame nor leave a past deadline spinning the event loop.
fn animation_due(now: Instant, active: bool, next: &mut Option<Instant>, period: Duration) -> bool {
    if !active {
        *next = None;
        false
    } else if next.is_none_or(|t| now >= t) {
        *next = Some(now + period);
        true
    } else {
        false
    }
}

/// A pane to restore: its folder, core terminal, scrollback file, chat.
type SavedPane = (PathBuf, Option<String>, Option<String>, Option<String>);

fn dialog_check_needed(term: &Term, reported: bool) -> bool {
    !term.at_input
        || reported
        || term
            .requests
            .iter()
            .any(|r| matches!(r, Request::Status(_)))
}

enum UserEvent {
    Repositories(WindowId, workspace::SpaceId, Result<Vec<PathBuf>, String>),
    LocalOperation(WindowId, &'static str, Result<String, String>),
    GitSync(WindowId, Vec<gitreview::SyncPlan>),
    CommitStaged(WindowId, gitreview::Batch, String),
    IndexChanged(WindowId, Result<(), String>),
    FileResults(
        WindowId,
        std::sync::Weak<()>,
        Result<Vec<panels::Row>, String>,
    ),
    PrepareWorkspace(WindowId, Box<WorkspaceCreation>),
    WorkspaceCreated(WindowId, Box<WorkspaceCreation>, Result<PathBuf, String>),
    ArchiveSpace(WindowId, workspace::SpaceId, Box<presets::Preset>, bool),
    /// The Dock icon was clicked.
    Reopen,
    /// A notification about a pane was clicked (`os::OPEN`) or its Allow
    /// button pressed (`os::ALLOW`).
    Notice(String, PaneId),
    /// A button of an agent-to-agent message notification: (action, ask id).
    PeerNotice(String, u64),
    /// Stop these core terminals (the user agreed).
    StopTerminals(Vec<String>),
    /// `ring do <action>`: run it in the window showing terminal `t` (if
    /// given), else the frontmost window.
    Do(String, Option<String>),
    /// `ring window`: the core asks for the windows' state (query id).
    WindowQuery(u64),
    /// `ring agent start` asks the person to trust a project's setup:
    /// (query id, project folder, what ringmaster.toml asks for).
    TrustQuery(u64, String, String, String),
    /// A commit subject an agent drafted for a space (or why not).
    CommitDraft(WindowId, workspace::SpaceId, Result<String, String>),
    PtyOutput(PaneId, Vec<u8>),
    PtyExited(PaneId),
    /// Saved sessions of one agent, for the open list of them.
    ChatSessions(WindowId, Vec<chat::history::Saved>),
    /// The files of the project Go To was opened in.
    ProjectFiles(WindowId, PathBuf, Vec<String>),
    /// The session of the agent in this pane is known: `ring chat <args>`
    /// takes its place.
    SwitchToChat(PaneId, String),
    /// A file picked for the next message of this pane's chat.
    ChatFile(PaneId, PathBuf),
    /// The microphone, the recognizer or macOS, for dictation number `0`.
    Dictation(u64, dictation::News),
    DictationLanguages(Vec<dictation::Language>),
    /// A core terminal changed size (in order with its output).
    CoreResize(PaneId, usize, usize),
    /// A web view has something to say.
    Web,
    /// A menu item was chosen (menu bar or right-click menu).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
    /// What is in a checkout that is to be deleted, for the sheet that asks.
    WorktreeSeen(WindowId, Result<Box<trees::Deletion>, String>),
    /// The yes to it.
    DeleteWorktree(WindowId, Box<trees::Doom>),
    /// The project's teardown script ran in it: whether it worked.
    TornDown(WindowId, Box<trees::Doom>, Result<(), String>),
    WorktreeDeleted(Result<String, String>),
    /// A look by the automatic cleanup is over.
    Cleaned(Result<trees::clean::Outcome, String>),
    /// New output of the tab row's status command (from runner `0`).
    StatusText(u64, String),
    /// A folder picked for the New Space window.
    FolderPicked(WindowId, PathBuf),
    /// New plan limits from the usage poller.
    Usage(Vec<(String, usage::Usage)>),
    /// A lifecycle event from the core (status, title, created...).
    Core(serde_json::Value),
    /// The connection to the core closed.
    CoreGone,
    /// GitHub answered about a branch's pull request (`pr::brief`).
    PullRequest,
    /// The branch in this checkout has a name now, instead of its stand-in.
    BranchNamed(PathBuf, String, Result<String, String>),
    /// What the agent of this chat needs to repair a pull request.
    PullRepair(PaneId, Result<(String, String), String>),
    /// Servers found in the terminals, what everything there takes.
    Ports(Vec<(PaneId, procs::Port)>),
    Resources(String),
    /// The branches of this repository, for the open list of what new work
    /// can start from.
    WorkBranches(PathBuf, Vec<pr::source::Item>),
    /// Its pull requests and issues, for the same list.
    WorkOnline(PathBuf, Result<Vec<pr::source::Item>, String>),
    /// The one that was asked for by its number.
    WorkFound(
        WindowId,
        PathBuf,
        Result<pr::source::Item, String>,
        Option<String>,
    ),
    /// GitHub answered: a newer release (None = this is the newest);
    /// `manual`: asked by the user (says "up to date" too).
    UpdateChecked(Result<Option<update::Release>, String>, bool),
    /// The new app is in place (or why not).
    UpdateInstalled(Result<(), String>),
    /// A template's agent started in the core (its terminal id), for this
    /// window, folder, as a new space.
    TemplateStarted(Result<String, String>, Option<WindowId>, PathBuf, bool),
    /// The one that goes on for a chat at its usage limit started.
    WentOn(Box<WentOn>),
}

/// An agent session continued in a new worktree once it is ready.
#[derive(Clone)]
struct ForkTask {
    agent: String,
    from: PathBuf,
    /// Where `from` sits in its checkout: the agent starts at the same
    /// place in the new one.
    sub: PathBuf,
    base: String,
    transcript: String,
}

/// The worktree a new workspace gets.
struct NewTree {
    /// Blank: named after its first message.
    branch: String,
    start: Option<String>,
    only: Vec<String>,
    /// A task over these repositories in the folder; none: it is one.
    repos: Vec<PathBuf>,
}

/// A `ringmaster.toml` a new workspace is set up by.
#[derive(Clone)]
struct Setup {
    /// Its repository in the folder of a task, blank for the workspace.
    at: PathBuf,
    config: projectsetup::Config,
    prepared: bool,
    /// Ran successfully: a retry (after the space couldn't open) doesn't
    /// run it again.
    done: bool,
}

/// What a new workspace is made for.
#[derive(Clone, Default)]
enum Why {
    #[default]
    Itself,
    /// The agent to start there with the old session's context.
    Fork(ForkTask),
    /// An issue, a pull request or a branch.
    Work(pr::source::Work),
}

#[derive(Clone)]
struct WorkspaceCreation {
    preset: presets::Preset,
    source: PathBuf,
    branch: Option<String>,
    start: Option<String>,
    /// The folders to check out, if not all.
    only: Vec<String>,
    save: bool,
    parent: Option<workspace::SpaceId>,
    repos: Vec<PathBuf>,
    setups: Vec<Setup>,
    created: Option<PathBuf>,
    /// Shared folders left out because the source didn't have them yet.
    skipped: Vec<String>,
    why: Why,
    /// The first message for its agent, for the person to finish.
    draft: Option<String>,
}

/// The open list of what new work can start from.
struct Sources {
    service: pr::hub::Service,
    wid: WindowId,
    root: PathBuf,
    branches: Vec<pr::source::Item>,
    /// None: GitHub is being asked. Err: why it has nothing.
    online: Option<Result<(), String>>,
}

/// One shell: terminal state + parser + process.
struct Pane {
    launch: presets::Launch,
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
    /// `status` is a permission dialog seen on the screen (the agent
    /// doesn't report it); holds what the agent reported before.
    asked_on_screen: Option<Option<engine::status::Report>>,
    /// The command running in its shell (OSC 133;C): when it started and
    /// its title.
    command: Option<(Instant, String)>,
    /// The title of the last one, running or not.
    ran: String,
    /// Name or command of a core terminal, for when it sets no title.
    label: Option<String>,
    /// Copy mode (vi keys over the scrollback), when on.
    copy: Option<engine::copymode::CopyMode>,
    /// How the chat in `term.chat` is shown: scroll, open parts, the
    /// message being written.
    chat_view: std::cell::RefCell<ChatView>,
}

/// Search in a pane's scrollback (Ghostty's start_search & co).
struct Search {
    query: String,
    /// Where typing goes in `query` (a byte offset).
    cursor: usize,
    matches: Vec<Span>,
    current: Option<Span>,
    /// Matches must be found again (new query or new output).
    dirty: bool,
    /// The query changed: select the match nearest the bottom.
    reselect: bool,
}

impl Pane {
    /// To the next match of the open search. False: none.
    fn next_match(&mut self, older: bool) -> bool {
        let Some(search) = &mut self.search else {
            return false;
        };
        if self.term.chat.is_some() {
            return self.chat_view.borrow_mut().next_match(older);
        }
        search.navigate(&mut self.term, older)
    }
}

impl Search {
    fn new(query: String) -> Search {
        Search {
            cursor: query.len(),
            query,
            matches: Vec::new(),
            current: None,
            dirty: true,
            reselect: true,
        }
    }

    fn set_query(&mut self, query: String) {
        self.cursor = query.len();
        self.query = query;
        self.dirty = true;
        self.reselect = true;
    }

    /// Edits the field like the palette's (cursor, words, paste); a
    /// changed query is searched again.
    fn edit(&mut self, change: impl FnOnce(&mut palette::Palette)) {
        let mut field = palette::Palette::new();
        field.query = self.query.clone();
        field.cursor = self.cursor.min(self.query.len());
        change(&mut field);
        self.cursor = field.cursor;
        if field.query != self.query {
            self.query = field.query;
            self.dirty = true;
            self.reselect = true;
        }
    }

    /// (current match, 1-based or 0 for none; how many).
    fn position(&self) -> (usize, usize) {
        let pos = self
            .current
            .and_then(|c| self.matches.iter().position(|m| *m == c))
            .map_or(0, |i| i + 1);
        (pos, self.matches.len())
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
            (true, None) => "Ringmaster",
            (false, _) => base,
        };
        if self.read_only {
            format!("{base} (read-only)")
        } else {
            base.to_string()
        }
    }

    /// The agent waits for a permission (blocked, kind "permission").
    fn asks_permission(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.state == "blocked" && s.kind.as_deref() == Some("permission"))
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
        match s.shown() {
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
            "paused" => Some((1, "‖", format!("{what}: paused"))),
            _ => None,
        }
    }
}

/// The window and everything in it.
/// How a window shows its frames.
enum Presenter {
    /// Metal draws the frame's scene (`metal.rs`).
    #[cfg(target_os = "macos")]
    Gpu(metal::Surface),
    /// The CPU draws pixels, shown as an image (`present.rs`).
    #[cfg(target_os = "macos")]
    Cpu(present::Presenter),
    /// wgpu draws the frame's scene on the render thread (`wgpu_gpu.rs`):
    /// always on Linux, on macOS with `RING_RENDERER=wgpu`.
    Wgpu(wgpu_gpu::Surface),
}

impl Presenter {
    /// The frame is a scene (GPU), not pixels.
    fn scene(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Presenter::Cpu(_) => false,
            _ => true,
        }
    }
}

struct Win {
    file_proxy: EventLoopProxy<UserEvent>,
    window: Rc<Window>,
    presenter: Presenter,
    /// The frame as a scene, when the GPU draws it.
    scene: engine::scene::Scene,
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
    /// Open command palette.
    palette: Option<palette::Palette>,
    /// Terminal inspector shown over the focused pane.
    inspector: bool,
    /// Sidebar width in columns; 0 = hidden.
    sidebar_cols: usize,
    /// This window's spaces and tabs. The shown tab's layout, focus,
    /// zoom and title are the fields above; the others are parked here.
    /// `panes` holds the panes of every tab.
    book: workspace::Book<TabState>,
    /// Draw the tab row (`tab_bar` config; the quick terminal never).
    tab_bar: bool,
    /// Only when the current space has more than one tab.
    tab_bar_auto: bool,
    /// What each drawn clickable part does (later entries on top).
    hits: Vec<(Rect, Ui)>,
    pane_header: HeaderMode,
    /// The usage bar (plan limits) along the bottom.
    usage_bar: bool,
    /// The drawn "+" menu, when open.
    popup: Option<popup::Popup>,
    /// The New Space window, when open.
    space_form: Option<spaceform::SpaceForm>,
    /// The Quick Command window, when open.
    cmd_form: Option<quickcmd::CommandForm>,
    /// Settings as it was when the Quick Command window opened from it:
    /// shown again when the window closes.
    settings_back: Option<(usize, usize)>,
    /// The welcome or What's New sheet, when shown.
    notice: Option<notice::Notice>,
    /// Where a drag would land, and the lifted copy of what is held (its
    /// rectangle and name) following the mouse.
    drop: Option<DropHint>,
    ghost: Option<(Rect, String)>,
    /// The sidebar's rows that move by dragging: where drawn, what, name.
    side_drags: Vec<(Rect, sidebar::Drag<Spot>, String)>,
    /// Where each tab chip was drawn last (they slide to a new place) and
    /// where the drop highlight was (it glides to the next one).
    tab_x: HashMap<workspace::TabId, f32>,
    /// Split tabs whose panes are folded away in the sidebar.
    folded_tabs: std::collections::HashSet<workspace::TabId>,
    zone_shown: Option<Rect>,
    /// A terminal shown over the tab without being part of it (herdr's
    /// peek): it has the focus while shown; `peek_prev` gets it back.
    peek: Option<PaneId>,
    peek_prev: PaneId,
    /// The settings screen, when open: (section, selected row).
    settings: Option<(usize, usize)>,
    /// Its Shortcuts section.
    shortcuts: shortcuts::Page,
    /// No spaces or terminals left: the window stays open with an empty
    /// screen (Ringmaster doesn't quit). The book keeps one ghost tab whose
    /// panes are gone; the next new tab replaces it.
    empty: bool,
    /// The last window, closed: its spaces stay (terminals ended), it is
    /// hidden until the Dock icon or a new terminal shows it again.
    retired: bool,
    /// Its last frame (logical) while neither zoomed nor full screen: what
    /// the session saves, so a zoomed window unzooms to its own size.
    normal_frame: Option<session::Frame>,
    /// When the window's size last changed: frames shortly after are shown
    /// in step with the window (Core Animation transaction), others aren't
    /// (that wait blocked the main thread on every frame).
    resized_at: Option<Instant>,
    /// Goes full screen at this time: at launch AppKit ignores it until the
    /// window has been on screen for a moment (restored sessions).
    fullscreen_at: Option<Instant>,
    /// Its Liquid Glass views.
    #[cfg(target_os = "macos")]
    glass: glass::Panels,
    /// When each panel drawn over the window opened (appear animations).
    appear: motion::Appear,
    /// When to draw the next frame of a panel coming in.
    appear_next: Option<Instant>,
    /// The last frame actually drew an animated agent mark.
    spins: bool,
    /// When the last frame was drawn, and a frame waiting for terminal
    /// output (`OUTPUT_GATHER` / `OUTPUT_FRAME`).
    drawn_at: Option<Instant>,
    output_next: Option<Instant>,
    /// Fully covered, minimized or on another Space (AppKit occlusion):
    /// no frames are drawn until it shows again.
    occluded: bool,
    /// Terminal mode: just the panes, like Ghostty (no sidebar, tab row,
    /// usage bar, pane headers or lists; they come back as they were).
    bare: bool,
    /// How far the sidebar's rows are scrolled; the row in front in the
    /// last picture (a new one comes into view), and an agent a key went to.
    side_scroll: sidebar::Scroll,
    side_current: Option<sidebar::Click<Spot, PaneId>>,
    side_agent: Option<PaneId>,
    side_clicked: Option<Instant>,
    /// The first settings row shown, and how many fit.
    settings_top: usize,
    settings_fit: usize,
    /// The sidebar folding to the left (false) or opening (true) since.
    side_slide: Option<(Instant, bool)>,
    /// The Files and Changes lists, when open (each its own block; both
    /// can be open).
    files: Option<PanelView>,
    changes: Option<PanelView>,
    panel_cols: usize,
    /// Where the sidebar, usage bar, Files and Changes sit
    /// (`dock::Block::ALL` order); the same in every window (App.ui).
    places: [dock::Place; 4],
}

/// An open Files or Changes list.
#[derive(Default)]
struct PanelView {
    search: Option<std::sync::Arc<()>>,
    browsers: HashMap<workspace::SpaceId, filebrowser::Browser>,
    selected: usize,
    keyboard: bool,
    pending: Option<(workspace::SpaceId, PathBuf, Option<PathBuf>)>,
    rows: Vec<panels::Row>,
    /// Its folder (repo top for Changes), or why it shows nothing.
    root: Option<PathBuf>,
    /// The merge that waits there (Changes).
    stopped: Option<panels::Stopped>,
    /// The repositories of a folder that is none itself, and the one that
    /// was picked; None is all of them (Changes).
    repos: Vec<panels::Repo>,
    repo: Option<PathBuf>,
    /// The folders its checkout is limited to (Files).
    only: Option<Vec<String>>,
    note: String,
    /// Folders expanded (Files).
    open: std::collections::HashSet<PathBuf>,
    scroll: usize,
}

impl PanelView {
    /// What changed in `dir`. In a folder with several repositories that is
    /// all of them, or the one that was picked: `root` says which.
    fn changes(&mut self, dir: &std::path::Path) -> Result<(PathBuf, Vec<panels::Row>), String> {
        let one = match taskfolder::read(dir) {
            Some(_) => Err(String::new()),
            None => panels::changes(dir),
        };
        let Err(why) = one else {
            self.repos.clear();
            return one;
        };
        let all = taskfolder::repos(dir);
        if all.is_empty() {
            return Err(why);
        }
        if all.len() > taskfolder::MOST {
            let n = all.len();
            return Err(format!("{n} repositories: open one as a space"));
        }
        self.repo = self
            .repo
            .take()
            .filter(|r| all.iter().any(|a| dir.join(a) == *r));
        let (repos, rows) = panels::changes_of(dir, &all, self.repo.as_deref());
        self.repos = repos;
        Ok((self.repo.clone().unwrap_or(dir.into()), rows))
    }

    /// Changes of several repositories, none of them picked.
    fn several(&self) -> bool {
        !self.repos.is_empty() && self.repo.is_none()
    }

    /// The repository this file is in, of several.
    fn repo_of(&self, path: &std::path::Path) -> Option<&panels::Repo> {
        self.repos.iter().find(|r| path.starts_with(&r.path))
    }

    /// The files in the list, without the headings.
    fn files(&self) -> usize {
        self.rows.iter().filter(|r| !r.dir).count()
    }
}

/// The color of what is said about a pull request.
fn pull_color(tone: pr::brief::Tone, palette: &[u32], quiet: u32) -> u32 {
    match tone {
        pr::brief::Tone::Bad => palette[9],
        pr::brief::Tone::Busy => palette[11],
        pr::brief::Tone::Good => palette[10],
        pr::brief::Tone::Quiet => quiet,
    }
}

/// The block a list sits in.
fn panel_block(kind: panels::Kind) -> dock::Block {
    match kind {
        panels::Kind::Files => dock::Block::Files,
        panels::Kind::Changes => dock::Block::Changes,
    }
}

const PANEL_KINDS: [panels::Kind; 2] = [panels::Kind::Files, panels::Kind::Changes];

#[derive(Clone, Copy, Debug, PartialEq)]
enum HeaderMode {
    Auto,
    Always,
    Never,
}

impl HeaderMode {
    fn parse(s: &str) -> HeaderMode {
        match s {
            "always" => HeaderMode::Always,
            "never" => HeaderMode::Never,
            _ => HeaderMode::Auto,
        }
    }
}

/// An in-app notice: an agent finished or needs you.
struct Toast {
    id: u64,
    title: String,
    body: String,
    tone: sidebar::Tone,
    /// Where clicking it goes.
    target: Option<(WindowId, PaneId)>,
    /// Or what clicking it does.
    action: Option<Action>,
    /// An Allow button: the agent in `target` asks for a permission.
    allow: bool,
    /// Or a button that does `action`.
    button: Option<&'static str>,
    /// Or an agent's message to another agent waits (core ask id).
    peer: Option<u64>,
    until: Instant,
}

/// What a click on something Ringmaster drew does.
#[derive(Clone, Debug, PartialEq)]
enum Ui {
    Files(chrome::FilesAction),
    GitMenu,
    /// Part of the interface that does nothing (but isn't a pane).
    None,
    Side(sidebar::Click<Spot, PaneId>),
    Tab(TabHit),
    /// Run an action.
    Act(Action),
    /// Focus a pane, then run an action on it (pane header buttons).
    PaneAct(PaneId, Action),
    /// A pane header's "…": its actions as a drawn menu.
    PaneMenu(PaneId),
    /// Focus a pane (its header).
    Focus(PaneId),
    /// An agent in the usage bar: drags along it, a click opens its menu.
    UsageItem(&'static str),
    /// A toast (`true` = its close button).
    Toast(u64, chrome::ToastPart),
    /// Peek: keep it as a tab / stop looking at it.
    PeekKeep,
    /// The "+" menu at the top right.
    NewMenu,
    /// Stop the peeked terminal's program.
    PeekStop,
    PeekClose,
    /// A row of the drawn menu (runs it) / beside it (closes it).
    PopupRow(usize),
    /// The × on a drawn menu row (deletes a saved space).
    PopupRemove(usize),
    PopupEdit(usize),
    PopupClose,
    /// The New Space window.
    Form(chrome::FormHit),
    CmdForm(chrome::CmdHit),
    CmdFormClose,
    /// The find bar of a pane.
    Find(PaneId, chrome::FindHit),
    /// A browser pane's toolbar, notes and page.
    Web(PaneId, chrome::WebHit),
    FormClose,
    /// A floating pane's terminal (clicks go to the pane, not the
    /// interface under it).
    Float(PaneId),
    /// A button of the welcome / What's New sheet / beside it.
    Notice(usize),
    NoticeClose,
    /// A row of the palette (runs it) / beside the palette (closes it).
    PaletteRow(usize),
    PaletteClose,
    Set(chrome::SetHit),
    SettingsClose,
    /// A row of the Files or Changes list.
    PanelRow(panels::Kind, usize),
    /// A block's empty part: dragging it moves the block (a click on the
    /// usage bar opens its menu).
    Grip(dock::Block),
    /// A floating block's bottom right corner: dragging resizes it.
    GripCorner(dock::Block),
}

/// What the mouse holds in a drag of the interface.
#[derive(Clone, Debug, PartialEq)]
enum Grab {
    /// A tab in the tab row: it reorders, drops on a pane (its panes join
    /// the shown tab), a space or outside the window.
    Tab(workspace::TabId),
    /// A pane by its header: a tile drops beside or onto another pane, on
    /// the tab row, a space or outside; a floating pane moves.
    Pane(PaneId),
    /// A floating pane's bottom right corner: resizes it.
    Corner(PaneId),
    /// A sidebar, usage bar or panel by an empty part: it docks to an edge
    /// or floats.
    Block(dock::Block),
    /// A floating block's bottom right corner: resizes it.
    BlockCorner(dock::Block),
    /// A sidebar row: it moves within its list.
    Row(sidebar::Drag<Spot>),
    /// A file or folder from the Files/Changes panel: its path is typed
    /// into the terminal (or agent) it is dropped on.
    File(PathBuf),
    /// An agent in the usage bar: it moves along the bar (`usage_order`).
    Usage(&'static str),
}

#[derive(Clone, Debug)]
struct UiDrag {
    grab: Grab,
    /// Where the press was and where the mouse was last.
    start: (f64, f64),
    last: (f64, f64),
    /// Moved far enough to be a drag rather than a click.
    moving: bool,
    /// What was held, where it was drawn at the press.
    origin: Rect,
    /// A click held back until the release (runs if it wasn't a drag).
    click: Option<Ui>,
}

/// Where a drag would land.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// Beside a pane of the shown tab (None: onto it, swapping places).
    Pane(PaneId, Option<engine::layout::Direction>),
    /// A tab of its own in the current space.
    NewTab,
    /// A new tab in this space of this window (a sidebar row).
    Space(WindowId, workspace::SpaceId),
    /// A window of its own (dropped outside the window).
    NewWindow,
    /// A block's new place.
    Block(dock::Block, dock::Place),
    /// A sidebar row goes before this one (None: its list's end).
    Row(Option<sidebar::Drag<Spot>>),
    /// Typed into this pane (a dropped file's path).
    Insert(PaneId),
    /// The pane floats here (its own place, or anywhere with ⌥).
    Float(Rect),
    /// A new tab in another window's current space (dropped on it).
    Window(WindowId),
}

/// What a drag shows while moving: where it lands and what is held.
#[derive(Clone, Debug)]
struct DropHint {
    target: Target,
    /// What lights up (an area, or a thin insertion line).
    zone: Rect,
    line: bool,
}

/// A tab of a window, as the sidebar points at it (tab 0 = whichever
/// tab holds the pane).
type Spot = (WindowId, workspace::TabId);

#[derive(Clone, Copy, Debug, PartialEq)]
enum TabHit {
    Show(workspace::TabId),
    Close(workspace::TabId),
    New,
}

/// A tab while it isn't shown.
struct TabState {
    layout: Layout,
    focused: PaneId,
    zoomed: bool,
    title_override: Option<String>,
}

impl TabState {
    fn new(pane: PaneId) -> TabState {
        TabState {
            layout: Layout::new(pane),
            focused: pane,
            zoomed: false,
            title_override: None,
        }
    }
}

impl Win {
    /// The window's frame in logical points (outer position, inner size).
    fn frame(&self) -> session::Frame {
        let scale = self.window.scale_factor();
        let pos = self
            .window
            .outer_position()
            .map(|p| p.to_logical::<f64>(scale))
            .unwrap_or(LogicalPosition::new(100.0, 100.0));
        let size = self.window.inner_size().to_logical::<f64>(scale);
        session::Frame {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
        }
    }

    /// Keeps the frame unless zoomed or full screen (see `normal_frame`).
    fn remember_frame(&mut self) {
        if self.window.fullscreen().is_none() && !self.window.is_maximized() {
            self.normal_frame = Some(self.frame());
        }
    }

    fn usage_px(&self) -> usize {
        if self.usage_bar && !self.bare {
            self.renderer.ui_h * 2
        } else {
            0
        }
    }

    fn place(&self, b: dock::Block) -> dock::Place {
        self.places[b.index()]
    }

    /// What each block asks for (only the shown ones).
    fn dock_wants(&self) -> Vec<dock::Want> {
        let (cw, ch) = (self.renderer.ui_w, self.renderer.ui_h);
        let height = self.window.inner_size().height as usize;
        let mut wants = Vec::new();
        let side = self.sidebar_px();
        if side > 0 {
            wants.push(dock::Want {
                block: dock::Block::Sidebar,
                place: self.place(dock::Block::Sidebar),
                across: side,
                // Across the top or bottom: a band a third of the window.
                along: height * 3 / 10,
                min: (side.min(cw * 16), ch * 10),
            });
        }
        let usage = self.usage_px();
        if usage > 0 {
            wants.push(dock::Want {
                block: dock::Block::Usage,
                place: self.place(dock::Block::Usage),
                across: 0,
                along: usage,
                min: (cw * 30, usage),
            });
        }
        for kind in PANEL_KINDS {
            if self.panel(kind).is_none() || self.bare {
                continue;
            }
            let block = panel_block(kind);
            wants.push(dock::Want {
                block,
                place: self.place(block),
                across: self.panel_cols * cw + cw,
                along: height * 2 / 5,
                min: (cw * 20, ch * 8),
            });
        }
        wants
    }

    /// The window cut into blocks, tab row and pane area.
    fn arranged(&self) -> dock::Arranged {
        let size = self.window.inner_size();
        let win = Rect {
            x: 0,
            y: 0,
            w: size.width as usize,
            h: size.height as usize,
        };
        let tab_h = if self.tab_bar_shown() {
            self.renderer.ui_h + self.renderer.ui_h / 2
        } else {
            0
        };
        dock::arrange(win, &self.dock_wants(), tab_h)
    }

    /// The usage bar, if shown.
    fn usage_rect(&self) -> Option<Rect> {
        self.arranged().rect(dock::Block::Usage)
    }

    /// Where panes go: the window minus the docked blocks and tab row.
    fn area(&self) -> Rect {
        self.arranged().area
    }

    fn panel(&self, kind: panels::Kind) -> Option<&PanelView> {
        match kind {
            panels::Kind::Files => self.files.as_ref(),
            panels::Kind::Changes => self.changes.as_ref(),
        }
    }

    fn panel_slot(&mut self, kind: panels::Kind) -> &mut Option<PanelView> {
        match kind {
            panels::Kind::Files => &mut self.files,
            panels::Kind::Changes => &mut self.changes,
        }
    }

    /// The open list under (x, y), if any (floating ones first: on top).
    fn panel_at(&self, x: f64, y: f64) -> Option<panels::Kind> {
        let a = self.arranged();
        let mut open: Vec<panels::Kind> = PANEL_KINDS
            .into_iter()
            .filter(|k| self.panel(*k).is_some())
            .collect();
        open.sort_by_key(|k| !matches!(self.place(panel_block(*k)), dock::Place::Float(_)));
        open.into_iter()
            .find(|k| a.rect(panel_block(*k)).is_some_and(|r| r.contains(x, y)))
    }

    /// Reloads the open lists' rows from git or the folder.
    fn refresh_panels(&mut self) {
        self.reload_panels(false);
    }

    fn reload_panels(&mut self, periodic: bool) {
        let Some(dir) = self.space_cwd(self.book.current_space()) else {
            for kind in PANEL_KINDS {
                if let Some(v) = self.panel_slot(kind).as_mut() {
                    v.search = None;
                    v.rows.clear();
                    v.root = None;
                    v.note = "Open a project folder first".into();
                }
            }
            self.window.request_redraw();
            return;
        };
        let sid = self.book.current_space();
        let remote = self.book.space(sid).is_some_and(|s| s.machine.is_some());
        let wid = self.window.id();
        let proxy = self.file_proxy.clone();
        for kind in PANEL_KINDS {
            let Some(v) = self.panel_slot(kind).as_mut() else {
                continue;
            };
            match kind {
                panels::Kind::Changes if remote => {
                    v.rows.clear();
                    v.root = None;
                    v.note = "Changes on SSH hosts are not available yet".into();
                }
                panels::Kind::Changes => match v.changes(&dir) {
                    Ok((top, rows)) => {
                        v.note = if rows.iter().all(|r| r.dir) {
                            "No changes".into()
                        } else {
                            String::new()
                        };
                        v.stopped = panels::Stopped::of(&top, &rows);
                        v.root = Some(top);
                        v.rows = rows;
                    }
                    Err(e) => {
                        v.note = e;
                        v.root = None;
                        v.repos.clear();
                        v.stopped = None;
                        v.rows.clear();
                    }
                },
                panels::Kind::Files => {
                    // Search snapshots refresh on explicit actions. The two-second timer
                    // must neither rescan huge trees at idle nor starve a pending search.
                    if periodic
                        && !remote
                        && v.browsers.get(&sid).is_some_and(|b| !b.filter.is_empty())
                    {
                        continue;
                    }
                    v.search = None;
                    if remote {
                        v.rows.clear();
                        v.root = None;
                        v.note = "Files on SSH hosts are not available yet".into();
                        continue;
                    }
                    let browser = v.browsers.entry(sid).or_default();
                    if browser.current().is_none()
                        && let Err(e) = browser.visit(&dir)
                    {
                        v.note = e;
                        v.rows.clear();
                        continue;
                    }
                    let root = browser.current().unwrap().to_path_buf();
                    v.only = worktree::only_at(&root);
                    if v.root.as_ref() != Some(&root) {
                        v.open.clear();
                        v.scroll = 0;
                    }
                    if !browser.filter.is_empty() {
                        v.root = Some(root.clone());
                        v.rows.clear();
                        v.note = format!("Searching for {}", browser.filter);
                        let token = std::sync::Arc::new(());
                        let guard = std::sync::Arc::downgrade(&token);
                        v.search = Some(token);
                        let query = browser.filter.clone();
                        let hidden = browser.hidden;
                        let text_search = browser.text_search;
                        let tx = proxy.clone();
                        std::thread::spawn(move || {
                            let cancelled = || guard.strong_count() == 0;
                            let result = if text_search {
                                panels::search_text(&root, &query, hidden, cancelled)
                            } else {
                                panels::search_tree(&root, &query, hidden, cancelled)
                            };
                            let _ = tx.send_event(UserEvent::FileResults(wid, guard, result));
                        });
                        continue;
                    }
                    if let Some(problem) = panels::folder_problem(&root) {
                        v.rows.clear();
                        (v.scroll, v.selected) = (0, 0);
                        v.note = problem;
                        v.root = Some(root);
                        continue;
                    }
                    v.rows = panels::tree(&root, &v.open, 3000);
                    if !browser.hidden {
                        v.rows.retain(|r| {
                            !r.path
                                .strip_prefix(&root)
                                .unwrap_or(&r.path)
                                .components()
                                .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
                        });
                    }
                    v.selected = v.selected.min(v.rows.len().saturating_sub(1));
                    v.note = if v.keyboard {
                        "Files focused · Esc returns to terminal".into()
                    } else {
                        browser.filter.clone()
                    };
                    v.root = Some(root);
                }
            }
            v.scroll = v.scroll.min(v.rows.len().saturating_sub(1));
        }
        // Reuse the status already collected by Changes without polling Git twice.
        if let Some(files) = &mut self.files
            && (self.changes.is_some() || !periodic)
        {
            panels::mark_files(
                &mut files.rows,
                self.changes.as_ref().map_or(&[], |v| v.rows.as_slice()),
            );
        }
        self.window.request_redraw();
    }

    /// Height of the tab row drawn above the panes (0 = hidden).
    fn tab_bar_px(&self) -> usize {
        self.tab_bar_rect().map_or(0, |r| r.h)
    }

    /// Terminal Mode keeps the tab row like Ghostty: shown once the space
    /// has more than one tab.
    fn tab_bar_shown(&self) -> bool {
        let several = self.book.tabs_of(self.book.current_space()).len() > 1;
        if self.bare {
            return several;
        }
        self.tab_bar && (!self.tab_bar_auto || several)
    }

    /// The tab row's rectangle, if shown.
    fn tab_bar_rect(&self) -> Option<Rect> {
        self.arranged().tabs
    }

    fn sidebar_px(&self) -> usize {
        if self.sidebar_cols == 0 || self.bare {
            return 0;
        }
        let full = self.sidebar_cols * self.renderer.ui_w
            + self.renderer.padding_px().max(self.renderer.ui_w / 2);
        (full as f32 * self.side_shown()).round() as usize
    }

    /// How much of the sidebar shows while it folds or opens (0 to 1).
    fn side_shown(&self) -> f32 {
        let Some((since, opening)) = self.side_slide else {
            return 1.0;
        };
        let t = since.elapsed().as_secs_f64() / motion::FOLD.as_secs_f64();
        motion::fold(t, opening) as f32
    }

    /// Starts folding the sidebar away or opening it (`cols` wide).
    fn slide_sidebar(&mut self, show: bool, cols: usize) {
        if show == (self.sidebar_cols > 0 && self.side_slide.is_none_or(|(_, o)| o)) {
            return;
        }
        // Folding from wherever an opening got to, and back.
        let from = if self.sidebar_cols == 0 {
            0.0
        } else {
            self.side_shown()
        };
        if show {
            self.sidebar_cols = cols;
        }
        let animate = !os::reduce_motion()
            && matches!(
                self.place(dock::Block::Sidebar),
                dock::Place::Edge(dock::Edge::Left | dock::Edge::Right)
            );
        if !animate {
            self.side_slide = None;
            if !show {
                self.sidebar_cols = 0;
            }
            self.relayout();
            self.window.request_redraw();
            return;
        }
        // Start partway when reversing, so the width doesn't jump.
        let t0 = motion::fold_resume(f64::from(from), show);
        let start = Instant::now()
            .checked_sub(motion::FOLD.mul_f64(t0))
            .unwrap_or_else(Instant::now);
        self.side_slide = Some((start, show));
        self.window.request_redraw();
    }

    /// Ends a finished fold/open; true while one is still moving.
    fn settle_slide(&mut self) -> bool {
        let Some((since, opening)) = self.side_slide else {
            return false;
        };
        if since.elapsed() < motion::FOLD {
            return true;
        }
        self.side_slide = None;
        if !opening {
            self.sidebar_cols = 0;
        }
        // The panes take their final size once (not on every frame).
        self.relayout();
        false
    }

    fn sidebar_rect(&self) -> Option<Rect> {
        self.arranged().rect(dock::Block::Sidebar)
    }

    /// Visible panes and their whole frames (header included).
    fn frames(&self) -> Vec<(PaneId, Rect)> {
        if let Some(id) = self.peek {
            return vec![(id, self.peek_rect())];
        }
        if self.zoomed {
            vec![(self.focused, self.area())]
        } else {
            self.layout.rects(self.area())
        }
    }

    /// Height of a pane header (0 = none): `pane_header` "auto" shows them
    /// when the tab is split.
    fn header_px(&self) -> usize {
        let show = self.peek.is_some()
            || !self.bare
                && match self.pane_header {
                    HeaderMode::Never => false,
                    HeaderMode::Always => true,
                    HeaderMode::Auto => !self.zoomed && self.layout.panes().len() > 1,
                };
        if show {
            self.renderer.ui_h + self.renderer.ui_h / 2
        } else {
            0
        }
    }

    /// Where a peeked terminal is drawn: most of the pane area.
    fn peek_rect(&self) -> Rect {
        let a = self.area();
        let (mx, my) = (a.w / 16, a.h / 14);
        Rect {
            x: a.x + mx,
            y: a.y + my,
            w: a.w.saturating_sub(2 * mx),
            h: a.h.saturating_sub(2 * my),
        }
    }

    /// Stops the peek: the pane comes out of the window (the caller keeps
    /// it as a tab or lets it go) and the tab's focus comes back.
    fn end_peek(&mut self) -> Option<(PaneId, Pane)> {
        let id = self.peek.take()?;
        let pane = self.panes.remove(&id)?;
        self.focused = if self.layout.panes().contains(&self.peek_prev) {
            self.peek_prev
        } else {
            self.layout.panes()[0]
        };
        if let Some(p) = self.panes.get_mut(&self.focused)
            && self.has_focus
        {
            send_focus(p, true);
        }
        self.relayout();
        self.update_title();
        self.window.request_redraw();
        Some((id, pane))
    }

    /// Ends a peek and lets its terminal go (it keeps running in the core).
    fn close_peek(&mut self) {
        if let Some((_, p)) = self.end_peek() {
            p.pty.keep();
        }
    }

    /// Visible panes and where their terminals are drawn (below the
    /// header).
    fn rects(&self) -> Vec<(PaneId, Rect)> {
        let head = self.header_px();
        self.frames()
            .into_iter()
            .map(|(id, r)| {
                (
                    id,
                    Rect {
                        y: r.y + head.min(r.h),
                        h: r.h.saturating_sub(head),
                        ..r
                    },
                )
            })
            .collect()
    }

    /// The pane under (x, y); a floating one is above the tiles.
    fn pane_at(&self, x: f64, y: f64) -> Option<(PaneId, Rect)> {
        self.rects()
            .into_iter()
            .rev()
            .find(|(_, r)| r.contains(x, y))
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
            let Some(term) = self.panes.get(&id).map(|p| &p.term) else {
                continue;
            };
            let (cols, rows) = self.renderer.grid_of(term, rect.w, rect.h);
            let (cw, ch, _) = self.renderer.cell_of(term);
            if let Some(p) = self.panes.get_mut(&id) {
                p.term.set_cell_px((cw, ch));
            }
            if let Some(p) = self.panes.get_mut(&id)
                && (cols, rows) != (p.term.cols(), p.term.rows())
            {
                // A core terminal's copy resizes when the core says so
                // (UserEvent::CoreResize), in order with its output.
                if p.pty.answers_queries() {
                    p.term.resize(cols, rows);
                }
                p.pty.resize(cols as u16, rows as u16, cw as u16, ch as u16);
            }
        }
        self.window.request_redraw();
    }

    /// Moves keyboard focus to pane `id` (reports focus to both apps).
    fn set_focus(&mut self, id: PaneId) {
        // A floating pane comes to the top when it gets the focus.
        if self.layout.is_floating(id) {
            self.layout.raise(id);
        }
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

    /// Takes the shown tab's state out (to park it).
    fn take_tab(&mut self) -> TabState {
        self.close_peek();
        let divider = self.layout.divider;
        let mut placeholder = Layout::new(self.focused);
        placeholder.divider = divider;
        TabState {
            layout: std::mem::replace(&mut self.layout, placeholder),
            focused: self.focused,
            zoomed: self.zoomed,
            title_override: self.title_override.take(),
        }
    }

    /// Makes `t` the shown tab's state.
    fn put_tab(&mut self, t: TabState) {
        let divider = self.layout.divider;
        self.layout = t.layout;
        self.layout.divider = divider;
        self.focused = t.focused;
        self.zoomed = t.zoomed;
        self.title_override = t.title_override;
    }

    /// Shows tab `to` (of this window). False if it's already shown.
    fn show_tab(&mut self, to: workspace::TabId) -> bool {
        if to != self.book.current {
            self.close_peek();
        }
        let park = self.take_tab();
        match self.book.switch(to, park) {
            Ok(state) => {
                if let Some(p) = self.panes.get_mut(&self.focused) {
                    send_focus(p, false);
                }
                self.put_tab(state);
                if let Some(p) = self.panes.get_mut(&self.focused)
                    && self.has_focus
                {
                    send_focus(p, true);
                }
                self.after_tab_change();
                true
            }
            Err(park) => {
                self.put_tab(park);
                false
            }
        }
    }

    /// Shows pane `id`: its tab comes up and it gets the focus.
    fn reveal(&mut self, id: PaneId) {
        if let Some(tab) = self.tab_of_pane(id) {
            self.show_tab(tab);
        }
        if self.zoomed && self.focused != id {
            self.zoomed = false;
            self.relayout();
        }
        self.set_focus(id);
        self.window.request_redraw();
    }

    /// Fits and shows whatever tab is now current.
    fn after_tab_change(&mut self) {
        self.refresh_panels();
        self.relayout();
        self.update_title();
        if self.has_focus {
            self.mark_seen(self.focused);
        }
        self.window.request_redraw();
    }

    /// The tab holding pane `id`.
    fn tab_of_pane(&self, id: PaneId) -> Option<workspace::TabId> {
        if self.layout.panes().contains(&id) {
            return Some(self.book.current);
        }
        self.book
            .parked()
            .find(|(_, t)| t.layout.panes().contains(&id))
            .map(|(tid, _)| tid)
    }

    /// Panes of tab `tid`, in reading order.
    fn panes_of_tab(&self, tid: workspace::TabId) -> Vec<PaneId> {
        if tid == self.book.current {
            return self.layout.panes();
        }
        self.book
            .parked()
            .find(|(t, _)| *t == tid)
            .map(|(_, t)| t.layout.panes())
            .unwrap_or_default()
    }

    /// Title of tab `tid`, without its agent mark.
    fn tab_title(&self, tid: workspace::TabId) -> String {
        let Some(focused) = self.tab_focus(tid) else {
            return String::new();
        };
        self.tab_name(tid).unwrap_or_else(|| {
            self.panes
                .get(&focused)
                .map(Pane::title)
                .unwrap_or_else(|| "Ringmaster".into())
        })
    }

    /// The person's own name for tab `tid`.
    fn tab_name(&self, tid: workspace::TabId) -> Option<String> {
        if tid == self.book.current {
            return self.title_override.clone();
        }
        let (_, tab) = self.book.parked().find(|(t, _)| *t == tid)?;
        tab.title_override.clone()
    }

    /// The focused pane of tab `tid` (shown or parked).
    fn tab_focus(&self, tid: workspace::TabId) -> Option<PaneId> {
        if tid == self.book.current {
            Some(self.focused)
        } else {
            self.book
                .parked()
                .find(|(t, _)| *t == tid)
                .map(|(_, t)| t.focused)
        }
    }

    /// The most urgent agent mark among a set of panes.
    fn mark_of(&self, panes: &[PaneId]) -> Option<(u8, &'static str, String)> {
        panes
            .iter()
            .filter_map(|p| self.panes.get(p)?.badge())
            .max_by_key(|b| b.0)
    }

    /// Folder of space `sid`: its shown tab's focused pane's.
    fn space_cwd(&self, sid: workspace::SpaceId) -> Option<PathBuf> {
        if let Some(space) = self.book.space(sid)
            && space.dir.is_some()
        {
            return space.folder(None);
        }
        let remembered = || self.book.space(sid).and_then(|s| s.dir.clone());
        let Some(tab) = self.book.space_tab(sid) else {
            return remembered();
        };
        let focused = if tab == self.book.current {
            self.focused
        } else {
            match self.book.parked().find(|(t, _)| *t == tab) {
                Some((_, t)) => t.focused,
                None => return remembered(),
            }
        };
        self.panes
            .get(&focused)
            .and_then(App::pane_cwd)
            .or_else(remembered)
    }

    /// This window's spaces as projects (those with a known folder).
    fn projects(&self) -> Vec<projects::Project> {
        if self.empty {
            return Vec::new();
        }
        self.book
            .spaces
            .iter()
            .filter_map(|s| {
                let dir = self.space_cwd(s.id)?;
                // One folder, one spelling (/tmp is /private/tmp).
                let dir = match &s.machine {
                    None => std::fs::canonicalize(&dir).unwrap_or(dir),
                    Some(_) => dir,
                };
                Some(projects::Project {
                    env: s.env.clone(),
                    name: s.name.clone(),
                    dir: dir.to_string_lossy().into_owned(),
                    machine: s.machine.clone(),
                    preset: s.preset.clone(),
                    asleep: s.asleep.clone(),
                    pinned: s.pinned,
                })
            })
            .collect()
    }

    /// A space's placeholder tab: no terminal in it (the space has none).
    fn is_ghost(&self, tid: workspace::TabId) -> bool {
        let layout = if tid == self.book.current {
            &self.layout
        } else {
            match self.book.parked().find(|(t, _)| *t == tid) {
                Some((_, t)) => &t.layout,
                None => return false,
            }
        };
        layout.panes().iter().all(|p| !self.panes.contains_key(p))
    }

    /// The shown tab is a space's placeholder (not the empty window).
    fn shown_ghost(&self) -> bool {
        !self.empty && self.peek.is_none() && self.is_ghost(self.book.current)
    }

    /// The space being looked at was put to sleep.
    fn asleep(&self) -> bool {
        let space = self.book.space(self.book.current_space());
        !self.empty && space.is_some_and(|s| s.asleep.is_some())
    }

    /// Drops space `sid`'s placeholder tabs once it has a real one.
    fn drop_ghosts(&mut self, sid: workspace::SpaceId) {
        let ghosts: Vec<workspace::TabId> = self
            .book
            .tabs_of(sid)
            .into_iter()
            .filter(|t| *t != self.book.current && self.is_ghost(*t))
            .collect();
        for g in ghosts {
            self.book.remove_parked(g);
        }
    }

    /// The top-level space made in folder `dir` (a repo's own space).
    fn space_of_dir(&self, dir: &std::path::Path) -> Option<workspace::SpaceId> {
        let same = |d: &std::path::Path| {
            d == dir || d.canonicalize().ok().as_deref() == dir.canonicalize().ok().as_deref()
        };
        self.book
            .spaces
            .iter()
            .find(|s| s.parent.is_none() && s.dir.as_deref().is_some_and(same))
            .map(|s| s.id)
    }

    /// Name of space `sid`: the user's, else the folder of its shown tab's
    /// focused pane.
    fn space_label(&self, sid: workspace::SpaceId) -> String {
        if let Some(name) = self.book.space(sid).and_then(|s| s.name.clone()) {
            return name;
        }
        // Named after the folder it was made in (kept: a `cd` in one of
        // its terminals doesn't rename it).
        if let Some(dir) = self.book.space(sid).and_then(|s| s.dir.clone()) {
            return sidebar::short_place(&dir.to_string_lossy());
        }
        let tab = self.book.space_tab(sid).unwrap_or(self.book.current);
        let focused = if tab == self.book.current {
            Some(self.focused)
        } else {
            self.book
                .parked()
                .find(|(t, _)| *t == tab)
                .map(|(_, t)| t.focused)
        };
        focused
            .and_then(|f| self.panes.get(&f))
            .and_then(App::pane_cwd)
            .or_else(|| self.book.space(sid).and_then(|s| s.dir.clone()))
            .map(|p| sidebar::short_place(&p.to_string_lossy()))
            .unwrap_or_else(|| "space".into())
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
                // A space with no terminals: the space's name.
                .unwrap_or_else(|| {
                    if self.empty {
                        "Ringmaster".into()
                    } else {
                        self.space_label(self.book.current_space())
                    }
                }),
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
    /// A tab of a window, by its id when it was closed.
    Tab(WindowId, workspace::TabId),
}

/// A tab closed by the user, its programs still running, waiting for Undo.
struct StashedTab {
    space: workspace::SpaceId,
    state: TabState,
    panes: Vec<(PaneId, Pane)>,
    until: Instant,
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
    activity: activity::Feed,
    proxy: EventLoopProxy<UserEvent>,
    /// Connection to the Ringmaster core (opened on first use).
    core: Option<Arc<daemon::Client>>,
    core_routes: backend::CoreRoutes,
    /// Every core terminal, for the sidebar (refreshed on core events).
    core_infos: Vec<daemon::proto::Info>,
    /// When to ask the core for a fresh list.
    core_refresh_at: Option<Instant>,
    /// Sidebar row under the mouse, and what each row of each window's
    /// sidebar does when clicked.
    /// What Ringmaster drew under the mouse (to redraw its hover once).
    hover_ui: Option<Rect>,
    /// The button the mouse rests on, and its tooltip.
    tip: tips::Rest<TipFor>,
    /// Dragging the sidebar's edge, or a split divider (its index).
    sidebar_drag: bool,
    /// The sidebar's width (columns) when its edge was grabbed: a drag
    /// that folds it keeps this for when it comes back.
    side_drag_from: usize,
    split_drag: Option<usize>,
    /// A pane header, tab or floating pane's corner held with the mouse.
    ui_drag: Option<UiDrag>,
    /// Another window lit as a drop target (a tab or pane dragged over it).
    drop_window: Option<WindowId>,
    /// What the user arranged by dragging: block places, pinned agents
    /// (`ui.toml`).
    ui: dock::Saved,
    /// The resize cursor shown over an edge or divider, if any.
    resize_cursor: Option<CursorIcon>,
    /// The core terminal the next `open_window` shows (session restore).
    attach_next: Option<String>,
    /// Keys whose press Ringmaster used (their release isn't sent).
    taken_keys: std::collections::HashSet<winit::keyboard::PhysicalKey>,
    /// set_window_theme for this session (None = follow macOS).
    window_theme: Option<winit::window::Theme>,
    /// Metal, shared by all windows; None = draw on the CPU.
    #[cfg(target_os = "macos")]
    gpu: Option<metal::Renderer>,
    /// wgpu and its render thread, made with the first window (it needs
    /// the event loop's display); Err = it couldn't start.
    wgpu: Option<Result<wgpu_gpu::Gpu, String>>,
    /// This Mac has Liquid Glass (macOS 26+).
    glass_ok: bool,
    /// Spaces as written to spaces.toml last, and when it was checked.
    projects_saved: Vec<projects::Project>,
    projects_checked: Instant,
    /// Saved projects are placed (at launch); only then is the file written.
    projects_ready: bool,
    /// Scrollback to show in the next new shell (a restored pane whose
    /// terminal is gone; `scrollback_restore`).
    history_next: Option<Vec<u8>>,
    /// The next new pane runs `ring chat` with these arguments.
    chat_next: Option<Vec<String>>,
    /// PATH of the user's login shell, once known (launchd's is short).
    login_path: Arc<std::sync::Mutex<Option<String>>>,
    /// The chat a mouse drag began in.
    chat_drag: Option<PaneId>,
    /// The sessions the list shows (agents answer one by one).
    chat_sessions: Vec<chat::history::Saved>,
    /// The folders they are of, and when the agents were asked.
    sessions_of: Option<(SessionsOf, Instant)>,
    /// The cursor and the highlighted part over a chat.
    chat_cursor: Option<(CursorIcon, Option<Rect>)>,
    /// The next pane runs on this SSH machine (opening a machine space).
    machine_next: Option<String>,
    /// Commands to type into new panes once their shell is ready.
    pending_type: HashMap<PaneId, (String, Instant)>,
    /// First messages for agents in terminals: pasted, not sent, once the
    /// agent takes text.
    drafts: HashMap<PaneId, Draft>,
    sources: Option<Sources>,
    /// What GitHub had the last time, by repository: the next list starts
    /// with it.
    online: HashMap<PathBuf, Vec<pr::source::Item>>,
    /// Restart Core is waiting for the old core to go.
    restart_after_core: bool,
    /// Agent commands the user's shell has (None until checked).
    agents_found: Arc<std::sync::Mutex<Option<Vec<String>>>>,
    /// The menu bar is built without shortcuts while the Quick Command
    /// window records a hotkey (menus would take ⌘ keys first).
    recording_key: bool,
    /// The menu bar is built for a program that takes ⌘ keys (the focused
    /// pane set mode ?7502): only the shortcuts Ringmaster keeps.
    program_keys: bool,
    /// Browser panes: the web view and what the window knows of each.
    browsers: HashMap<PaneId, Browser>,
    /// The keys that stay Ringmaster's in a page; empty = not looked up yet.
    web_keys: Rc<HashSet<engine::keybind::Trigger>>,
    /// The next pane is local whatever space is current (a new space or
    /// window being made).
    local_next: bool,
    env_next: Option<std::collections::BTreeMap<String, String>>,
    workspace_retry: HashMap<WindowId, Box<WorkspaceCreation>>,
    workspace_busy: std::collections::HashSet<WindowId>,
    /// The next window shows this tab (moved from another window).
    adopt_next: Option<(TabState, Vec<(PaneId, Pane)>)>,
    user: UserLayer,
    wins: HashMap<WindowId, Win>,
    /// Window the current event or action is for.
    active: Option<WindowId>,
    /// Last window that had keyboard focus (target of menu commands).
    key_win: Option<WindowId>,
    next_id: PaneId,
    modifiers: ModifiersState,
    mouse: PhysicalPosition<f64>,
    /// Left-button drag in progress: pane and selection anchor (a caret
    /// for `SelectBy::Cell`, else the cell pressed).
    drag: Option<(PaneId, Point)>,
    /// What the drag grows by (a double click: words, triple: lines).
    sel_by: SelectBy,
    /// Option held at the press: a rectangle.
    sel_block: bool,
    /// A plain (or Option) single click: if it ends without a drag, the
    /// shell's cursor moves there (in the command being typed).
    sel_move: bool,
    /// Next autoscroll step while dragging past a pane's top or bottom.
    sel_scroll_at: Option<Instant>,
    last_click: Option<Click>,
    /// Sub-line remainder of trackpad scrolling, in pixels.
    scroll_pixels: f64,
    /// Panes with new output, looked at for a permission dialog then.
    dialog_due: HashMap<PaneId, Instant>,
    /// What the programs in the terminals use and listen on.
    glance: Glance,
    /// Pull requests of chats whose checks run.
    watches: Vec<PullWatch>,
    /// When a chat at its usage limit was told who could go on instead.
    others_at: HashMap<PaneId, Instant>,
    /// How often a name was looked for, for the branch in this folder, and
    /// whether that goes on now.
    naming: HashMap<PathBuf, (u8, bool)>,
    /// Worktrees whose teardown script runs now.
    tearing: HashSet<PathBuf>,
    /// When worktrees are looked through next; None while it is off or
    /// at work.
    clean_next: Option<Instant>,
    cleaning: bool,
    /// Held while Ringmaster is open (`keep_awake = "on"`); while agents
    /// work the core keeps the computer awake and says so.
    awake: Option<os::Awake>,
    core_awake: bool,
    /// Somebody speaks instead of typing; how many times that was started.
    dictation: Option<Dictation>,
    dictations: u64,
    spoken_here: std::cell::RefCell<SpokenHere>,
    /// Sub-pixel remainder of wheel reports in pixels (mode 7503), x and y.
    wheel_px: (f64, f64),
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
    tab_stash: HashMap<(WindowId, workspace::TabId), StashedTab>,
    /// When Ringmaster started (animation frames).
    started: Instant,
    /// In-app notices (agent finished / needs you), newest first.
    toasts: Vec<Toast>,
    next_toast: u64,
    /// When the spinners were last asked to move.
    spin_drawn: Option<Instant>,
    dock_badge: usize,
    /// Last line of `tab_bar_command`, and which runner sends it.
    status_command: String,
    /// Plan limits per agent (usage bar), and which agents to read.
    usage: Vec<(String, usage::Usage)>,
    usage_wanted: Arc<std::sync::Mutex<Vec<String>>>,
    status_gen: Arc<std::sync::atomic::AtomicU64>,
    clock_at: Option<Instant>,
    panel_at: Option<Instant>,
    /// Monospace fonts and system sounds, for the settings screen.
    pick_lists: std::cell::OnceCell<(Vec<String>, Vec<String>)>,
    /// The quick terminal's window, once created.
    quick: Option<WindowId>,
    /// Running the close the user already confirmed (no second question).
    confirmed: bool,
    /// What `import_settings` found and asked about.
    importing: Option<importer::Plan>,
    /// toggle_background_opacity: show the window opaque for now.
    opaque_override: bool,
    /// Actions of the registered `global:` hotkeys.
    global_actions: Vec<Action>,
    /// Recent key presses for the inspector.
    key_log: std::collections::VecDeque<String>,
    /// Keys of a key sequence typed so far (`ctrl+a>n`), and the bytes
    /// they would have sent.
    pending_keys: Vec<engine::keybind::Trigger>,
    /// The last key press: output right after it (the echo) is drawn at
    /// once, not paced.
    key_at: Option<Instant>,
    /// The last mouse press.
    press_at: Option<Instant>,
    pending_bytes: Vec<u8>,
    /// Active key tables, innermost last; true = one-shot.
    key_tables: Vec<(String, bool)>,
    /// Command palette entries (built once).
    palette_entries: Vec<(String, Action)>,
    /// The commands and keys of Settings > Shortcuts, while it is shown.
    shortcuts: Option<Shortcuts>,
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
    /// The theme was picked in the View menu: it stops following the
    /// macOS appearance until the config is reloaded.
    theme_picked: bool,
    /// Every theme with its colors, for the Themes gallery in Settings
    /// (loaded when it shows, dropped on reload).
    theme_cards: Vec<(String, config::Theme)>,
    /// A newer release GitHub told about.
    update: Option<update::Release>,
    /// A check or download is running.
    update_busy: bool,
    /// Next automatic check (`update_check`).
    update_next: Option<Instant>,
    /// The version whose "available" toast was shown (once).
    update_told: Option<String>,
    /// Dark Mode when the theme was last picked from the config.
    dark_seen: bool,
    /// Next look at the macOS appearance (only for `light:…,dark:…`).
    theme_check_at: Instant,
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
            activity: Default::default(),
            core_refresh_at: None,
            hover_ui: None,
            tip: Default::default(),
            sidebar_drag: false,
            side_drag_from: 0,
            split_drag: None,
            ui_drag: None,
            ui: dock::load(&dock::path()),
            resize_cursor: None,
            attach_next: None,
            taken_keys: Default::default(),
            window_theme: None,
            projects_saved: Vec::new(),
            projects_checked: Instant::now(),
            projects_ready: false,
            wgpu: None,
            #[cfg(target_os = "macos")]
            gpu: if std::env::var("RING_RENDERER").is_ok_and(|r| r == "cpu" || r == "wgpu") {
                None
            } else {
                metal::Renderer::new()
                    .inspect_err(|e| eprintln!("ring: {e}; drawing on the CPU"))
                    .ok()
            },
            glass_ok: {
                if let Some(rgb) = os::system_accent() {
                    chrome::set_system_accent(rgb);
                }
                #[cfg(target_os = "macos")]
                let ok = glass::available()
                    && !std::env::var("RING_RENDERER").is_ok_and(|r| r == "wgpu");
                #[cfg(not(target_os = "macos"))]
                let ok = false;
                ok
            },
            history_next: None,
            chat_next: None,
            login_path: Default::default(),
            chat_drag: None,
            chat_sessions: Vec::new(),
            sessions_of: None,
            chat_cursor: None,
            machine_next: None,
            pending_type: HashMap::new(),
            drafts: HashMap::new(),
            sources: None,
            online: HashMap::new(),
            restart_after_core: false,
            agents_found: Arc::new(std::sync::Mutex::new(None)),
            recording_key: false,
            program_keys: false,
            browsers: HashMap::new(),
            web_keys: Rc::default(),
            local_next: false,
            env_next: None,
            workspace_retry: Default::default(),
            workspace_busy: Default::default(),
            adopt_next: None,
            modifiers: ModifiersState::empty(),
            mouse: PhysicalPosition::new(0.0, 0.0),
            drag: None,
            sel_by: SelectBy::Cell,
            sel_block: false,
            sel_move: false,
            sel_scroll_at: None,
            last_click: None,
            scroll_pixels: 0.0,
            dialog_due: HashMap::new(),
            glance: Glance::default(),
            watches: Vec::new(),
            others_at: HashMap::new(),
            naming: HashMap::new(),
            tearing: HashSet::new(),
            clean_next: None,
            cleaning: false,
            awake: None,
            dictation: None,
            dictations: 0,
            spoken_here: Default::default(),
            core_awake: false,
            wheel_px: (0.0, 0.0),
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
            tab_stash: HashMap::new(),
            started: Instant::now(),
            toasts: Vec::new(),
            next_toast: 1,
            spin_drawn: None,
            dock_badge: 0,
            pick_lists: std::cell::OnceCell::new(),
            status_command: String::new(),
            usage: Vec::new(),
            usage_wanted: Arc::new(std::sync::Mutex::new(Vec::new())),
            status_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            clock_at: None,
            panel_at: None,
            quick: None,
            drop_window: None,
            global_actions: Vec::new(),
            opaque_override: false,
            confirmed: false,
            importing: None,
            pending_keys: Vec::new(),
            key_at: None,
            press_at: None,
            key_log: std::collections::VecDeque::new(),
            pending_bytes: Vec::new(),
            key_tables: Vec::new(),
            palette_entries: palette::with_plugins(),
            shortcuts: None,
            mouse_held: None,
            last_motion: None,
            theme_name: String::new(),
            theme_picked: false,
            theme_cards: Vec::new(),
            update: None,
            update_busy: false,
            update_next: Some(Instant::now() + Duration::from_secs(5)),
            update_told: None,
            dark_seen: false,
            theme_check_at: Instant::now(),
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
        // A space on an SSH machine runs ssh instead of a local shell.
        let machine = existing.is_none().then(|| self.spawn_machine()).flatten();
        let chat = match (&existing, &machine) {
            (None, None) => self.chat_next.take(),
            _ => None,
        };
        let cfg = &self.user.config;
        let mut spec = match (&machine, &chat) {
            (Some(target), _) => {
                let home = dirs::home_dir().unwrap_or(cwd);
                daemon::server::default_spec(&self.user, &machines::ssh_argv(target), home)
            }
            (None, Some(args)) => self.chat_spec(args.clone(), cwd),
            (None, None) => shell::build(
                &ShellOptions {
                    shell: &cfg.shell,
                    login: cfg.shell_login,
                    prompt: &cfg.prompt,
                    right_prompt: &cfg.right_prompt,
                    integration: cfg.shell_integration,
                    cursor: shell::prompt_cursor(cfg),
                    cwd,
                },
                &shell::integration_dir(),
            ),
        };
        let env = self.env_next.clone().unwrap_or_else(|| {
            if self.local_next {
                Default::default()
            } else {
                win_ref!(self)
                    .and_then(|w| w.book.space(w.book.current_space()))
                    .map(|s| s.env.clone())
                    .unwrap_or_default()
            }
        });
        if machine.is_none() {
            spec.env.retain(|(key, _)| !env.contains_key(key));
            spec.env.extend(env.clone());
        }
        let launch = presets::Launch {
            command: chat.as_deref().map(program_command).unwrap_or_default(),
            cwd: machine
                .is_none()
                .then(|| spec.cwd.to_string_lossy().into_owned()),
            env,
        };
        let id = self.next_id;
        self.next_id += 1;
        let history = if existing.is_none() && chat.is_none() {
            self.history_next.take()
        } else {
            None
        };
        if self.user.config.core || existing.is_some() {
            match self.core_pane(
                id,
                cols,
                rows,
                spec.clone(),
                existing.clone(),
                history.as_deref(),
            ) {
                Ok(mut pane) => {
                    pane.launch = launch;
                    return Ok((id, pane));
                }
                Err(e) if existing.is_some() => return Err(e),
                Err(e) => eprintln!("ring: core: {e}; starting the shell in this window"),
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
        let mut term = Term::new(cols, rows, cfg.scrollback_lines);
        term.clear_to_scrollback = cfg.clear_to_scrollback;
        term.inline_images = cfg.inline_images;
        let mut parser = Parser::new();
        if let Some(h) = &history {
            parser.advance(&mut term, h);
            term.responses.clear();
            term.requests.clear();
        }
        let pane = Pane {
            launch,
            term,
            parser,
            pty: Backend::Local(pty),
            read_only: false,
            title_override: None,
            search: None,
            status: None,
            status_seen: false,
            asked_on_screen: None,
            command: None,
            ran: String::new(),
            copy: None,
            chat_view: Default::default(),
            label: None,
        };
        Ok((id, pane))
    }

    /// The SSH machine a new pane should run on: `machine_next` (set while
    /// opening a machine space), else the active window's current space's.
    fn spawn_machine(&self) -> Option<String> {
        if self.machine_next.is_some() {
            return self.machine_next.clone();
        }
        if self.local_next {
            return None;
        }
        let w = win_ref!(self)?;
        w.book.space(w.book.current_space())?.machine.clone()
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
                Ok(p) => {
                    // The terminal still runs: it has its own scrollback.
                    self.history_next = None;
                    self.chat_next = None;
                    return Ok(p);
                }
                Err(e) => eprintln!("ring: reattach: {e}; starting a new shell"),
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
            if ev["ev"] == "do" {
                let action = ev["action"].as_str().unwrap_or_default().to_string();
                let t = ev["t"].as_str().map(String::from);
                let _ = proxy.send_event(UserEvent::Do(action, t));
                return;
            }
            if ev["ev"] == "window"
                && let Some(q) = ev["q"].as_u64()
            {
                let _ = proxy.send_event(UserEvent::WindowQuery(q));
                return;
            }
            if ev["ev"] == "trust"
                && let Some(q) = ev["q"].as_u64()
            {
                let text = |k: &str| ev[k].as_str().unwrap_or_default().to_string();
                let _ = proxy.send_event(UserEvent::TrustQuery(
                    q,
                    text("dir"),
                    text("summary"),
                    text("schedule"),
                ));
                return;
            }
            // "removed": by somebody else (`ring rm`); a pane that is closed
            // here has no route any more.
            if matches!(ev["ev"].as_str(), Some("exit" | "removed"))
                && let Some(pane) = ev["t"].as_str().and_then(pane_of)
            {
                let _ = proxy.send_event(UserEvent::PtyExited(pane));
            }
            let _ = proxy.send_event(UserEvent::Core(ev));
        })?;
        let client = Arc::new(client);
        // Lifecycle events keep the sidebar current.
        drop(client.request(daemon::proto::Op::Events));
        // This window app runs `ring do` actions.
        drop(client.request(daemon::proto::Op::WindowApp));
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
        history: Option<&[u8]>,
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
                        history: history.map(daemon::proto::b64),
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
        term.clear_to_scrollback = self.user.config.clear_to_scrollback;
        term.inline_images = self.user.config.inline_images;
        // The cells the core sized the images for.
        if let (Some(w @ 1..), Some(h @ 1..)) = (v["cell"][0].as_u64(), v["cell"][1].as_u64()) {
            term.set_cell_px((w as usize, h as usize));
        }
        let mut parser = Parser::new();
        if let Some(snap) = v["snapshot"].as_str().and_then(engine::grid::base64_decode) {
            parser.advance(&mut term, &snap);
            // Replies to queries in the snapshot were the core's to give.
            term.responses.clear();
            term.requests.clear();
        }

        Ok(Pane {
            launch: presets::Launch::default(),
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
            asked_on_screen: None,
            command: None,
            ran: String::new(),
            copy: None,
            chat_view: Default::default(),
            label: v["info"]["name"]
                .as_str()
                .or(v["info"]["command"].as_str())
                .map(String::from),
        })
    }

    /// Opens a window with one shell in `cwd`. With `tab_of`, the window
    /// becomes a native tab next to that window.
    /// What draws a new window: Metal (else the CPU) on macOS, wgpu on
    /// Linux or with `RING_RENDERER=wgpu`.
    fn make_presenter(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: &Rc<Window>,
    ) -> Result<Presenter, String> {
        #[cfg(target_os = "macos")]
        if !std::env::var("RING_RENDERER").is_ok_and(|r| r == "wgpu") {
            return Ok(match &self.gpu {
                Some(gpu) => match gpu.surface(window) {
                    Ok(s) => Presenter::Gpu(s),
                    Err(e) => {
                        eprintln!("ring: {e}; drawing on the CPU");
                        Presenter::Cpu(present::Presenter::new(window)?)
                    }
                },
                None => Presenter::Cpu(present::Presenter::new(window)?),
            });
        }
        let gpu = self
            .wgpu
            .get_or_insert_with(|| wgpu_gpu::Gpu::new(Box::new(event_loop.owned_display_handle())));
        match gpu {
            Ok(gpu) => gpu.surface(window).map(Presenter::Wgpu),
            Err(e) => Err(e.clone()),
        }
    }

    fn open_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        cwd: PathBuf,
        quick: Option<(LogicalPosition<f64>, LogicalSize<f64>)>,
    ) -> Result<WindowId, String> {
        let cfg = self.user.config.clone();
        // The first space's folder (its name until renamed).
        let start_dir = cwd.clone();

        // Size the window from the cell size at scale 1 (logical pixels).
        let probe = make_renderer(&cfg, 1.0)?;
        let pad = probe.padding_px() * 2;
        let logical = LogicalSize::new(
            (cfg.columns as usize * probe.cell_w + pad) as f64,
            (cfg.rows as usize * probe.cell_h + pad) as f64,
        );
        let mut attrs = Window::default_attributes()
            .with_title("Ringmaster")
            .with_inner_size(logical)
            .with_min_inner_size(LogicalSize::new(200.0, 100.0))
            .with_active(!no_activate())
            .with_theme(self.window_theme);
        if let Some((pos, size)) = quick {
            // Quick terminal: borderless, on top, across the top of a screen.
            attrs = attrs
                .with_inner_size(size)
                .with_position(pos)
                .with_decorations(false)
                .with_window_level(WindowLevel::AlwaysOnTop);
            #[cfg(target_os = "macos")]
            {
                attrs = attrs.with_tabbing_identifier("ring-quick");
            }
        }
        // Linux: the desktop file's name, so docks and taskbars group the
        // windows under Ringmaster's icon.
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, "ringmaster", "ringmaster");
            attrs = WindowAttributesExtX11::with_name(attrs, "ringmaster", "ringmaster");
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
        let presenter = self.make_presenter(event_loop, &window)?;
        set_window_look(
            &window,
            &cfg,
            &self.user.theme,
            self.opaque_override,
            self.glass_wanted(),
        );

        let size = window.inner_size();
        let (cols, rows) = renderer.grid_size(size.width as usize, size.height as usize);
        // A tab moved out of another window keeps its panes.
        let (state, panes) = match self.adopt_next.take() {
            Some(moved) => moved,
            None => {
                let attach = self.attach_next.take();
                self.local_next = true;
                let made = self.pane_or_shell(cols, rows, cwd, attach);
                self.local_next = false;
                let (id, pane) = made?;
                pane.pty.resize(
                    cols as u16,
                    rows as u16,
                    renderer.cell_w as u16,
                    renderer.cell_h as u16,
                );
                (TabState::new(id), vec![(id, pane)])
            }
        };

        let mut win = Win {
            file_proxy: self.proxy.clone(),
            window,
            presenter,
            scene: Default::default(),
            pixels: Vec::new(),
            renderer,
            layout: state.layout,
            panes: panes.into_iter().collect(),
            focused: state.focused,
            zoomed: state.zoomed,
            has_focus: true,
            ns_id: 0,
            on_top: false,
            title_override: state.title_override,
            closed_until: None,
            palette: None,
            inspector: false,
            sidebar_cols: if quick.is_none() && cfg.sidebar {
                cfg.sidebar_width as usize
            } else {
                0
            },
            book: {
                let mut book = workspace::Book::new();
                book.spaces[0].dir = Some(start_dir);
                book
            },
            tab_bar: quick.is_none() && cfg.tab_bar != "never",
            tab_bar_auto: cfg.tab_bar == "auto",
            hits: Vec::new(),
            peek: None,
            peek_prev: 0,
            settings: None,
            shortcuts: shortcuts::Page::default(),
            empty: false,
            retired: false,
            normal_frame: None,
            resized_at: None,
            fullscreen_at: None,
            #[cfg(target_os = "macos")]
            glass: glass::Panels::default(),
            appear: motion::Appear::default(),
            appear_next: None,
            spins: false,
            drawn_at: None,
            output_next: None,
            occluded: false,
            bare: quick.is_none() && self.ui.terminal_mode,
            side_scroll: Default::default(),
            side_current: None,
            side_agent: None,
            side_clicked: None,
            settings_top: 0,
            settings_fit: 0,
            side_slide: None,
            files: (quick.is_none() && self.ui.is_open(dock::Block::Files))
                .then(PanelView::default),
            changes: (quick.is_none() && self.ui.is_open(dock::Block::Changes))
                .then(PanelView::default),
            panel_cols: cfg.panel_width as usize,
            places: dock::Block::ALL.map(|b| self.ui.place(b)),
            usage_bar: quick.is_none() && usage_bar_on(&cfg),
            popup: None,
            space_form: None,
            cmd_form: None,
            settings_back: None,
            notice: None,
            drop: None,
            ghost: None,
            side_drags: Vec::new(),
            tab_x: HashMap::new(),
            folded_tabs: Default::default(),
            zone_shown: None,
            pane_header: if quick.is_none() {
                HeaderMode::parse(&cfg.pane_header)
            } else {
                HeaderMode::Never
            },
        };
        os::disallow_native_tabs(&win.window);
        win.ns_id = os::ns_id(&win.window);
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
        // An empty space: its folder.
        .or_else(|| {
            win_ref!(self)
                .filter(|w| w.shown_ghost())
                .and_then(|_| self.space_folder())
                .filter(|d| d.is_dir())
        })
        .unwrap_or_else(|| self.user.config.start_dir())
    }

    fn new_window(&mut self, event_loop: &ActiveEventLoop, as_tab: bool) -> bool {
        let inherit = if as_tab {
            self.user.config.tab_inherit_cwd
        } else {
            self.user.config.window_inherit_cwd
        };
        let cwd = self.inherited_cwd(inherit);
        match self.open_window(event_loop, cwd, None) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("ring: new window: {e}");
                false
            }
        }
    }

    /// Closes a window and its shells; quits after the last one.
    /// Windows the user can see (not closed-but-kept-for-undo).
    fn open_windows(&self) -> impl Iterator<Item = (&WindowId, &Win)> {
        self.wins.iter().filter(|(_, w)| w.closed_until.is_none())
    }

    /// Open windows that keep Ringmaster running: the quick terminal doesn't
    /// (it hides itself, so Ringmaster would live on with nothing to show).
    fn regular_windows(&self) -> impl Iterator<Item = (&WindowId, &Win)> {
        self.open_windows()
            .filter(|(id, _)| Some(**id) != self.quick)
    }

    /// How long closed things stay restorable; None = undo is off.
    fn undo_deadline(&self) -> Option<Instant> {
        let secs = self.user.config.undo_timeout;
        (secs > 0.0).then(|| Instant::now() + Duration::from_secs_f32(secs))
    }

    /// Closes a window by the user's request: it is hidden and kept for
    /// `undo_timeout` (its shells keep running), then dropped. The last
    /// open window really closes (and Ringmaster quits).
    fn close_window_undoable(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        let others = self.regular_windows().filter(|(w, _)| **w != id).count();
        let Some(until) = self.undo_deadline().filter(|_| others > 0) else {
            self.close_window(event_loop, id);
            return;
        };
        let Some(w) = self.wins.get_mut(&id) else {
            return;
        };
        w.closed_until = Some(until);
        w.window.set_visible(false);
        self.undo.push(Undoable::Window(id));
        self.redo.clear();
        self.forget_window(id);
    }

    /// Whether windows show Liquid Glass (GPU, macOS 26+, the setting).
    fn glass_wanted(&self) -> bool {
        #[cfg(target_os = "macos")]
        let gpu = self.gpu.is_some();
        #[cfg(not(target_os = "macos"))]
        let gpu = false;
        gpu && self.glass_ok && self.user.config.liquid_glass
    }

    /// The empty window, if there is one (there is at most one: only the
    /// last regular window becomes empty).
    fn empty_window_id(&self) -> Option<WindowId> {
        self.wins
            .iter()
            .find(|(_, w)| w.empty || w.retired)
            .map(|(id, _)| *id)
    }

    /// The Dock icon was clicked: shows the empty window if it was hidden,
    /// or opens a window if there is none.
    fn on_reopen(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(id) = self.empty_window_id() {
            self.show_retired(id);
            let w = &self.wins[&id];
            w.window.set_visible(true);
            w.window.focus_window();
            self.active = Some(id);
        } else if self.regular_windows().next().is_none() {
            self.new_window(event_loop, true);
        }
    }

    /// Ends every pane of window `wid` and leaves it open and empty.
    fn empty_window(&mut self, wid: WindowId) {
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        w.end_peek();
        w.panes.clear();
        w.layout = Layout::new(w.focused);
        w.empty = true;
        w.zoomed = false;
        w.title_override = None;
        w.settings = None;
        w.window.set_title("Ringmaster");
        if self.drag.is_some() && self.active == Some(wid) {
            self.drag = None;
        }
        self.redraw_all();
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

    /// Tabs (of the active window's current space) `close_tab:<mode>`
    /// would close.
    fn doomed_tabs(&self, mode: CloseTabMode) -> Vec<workspace::TabId> {
        let Some(w) = win_ref!(self) else {
            return Vec::new();
        };
        let cur = w.book.current;
        let tabs = w.book.tabs_of(w.book.current_space());
        let me = tabs.iter().position(|t| *t == cur).unwrap_or(0);
        match mode {
            CloseTabMode::This => vec![cur],
            CloseTabMode::Other => tabs.into_iter().filter(|t| *t != cur).collect(),
            CloseTabMode::Right => tabs.into_iter().skip(me + 1).collect(),
        }
    }

    /// Programs (other than idle shells) that `action` would close.
    fn running_for(&self, action: &Action) -> Vec<String> {
        let in_tabs = |tabs: Vec<workspace::TabId>| -> Vec<String> {
            let Some(w) = win_ref!(self) else {
                return Vec::new();
            };
            tabs.iter()
                .flat_map(|t| w.panes_of_tab(*t))
                .filter_map(|p| w.panes.get(&p)?.pty.running_program())
                .collect()
        };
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
            Action::CloseTab(mode) => return in_tabs(self.doomed_tabs(*mode)),
            // The × of a background terminal ends its program too.
            Action::StopTerminal(t) => {
                return self
                    .core
                    .as_ref()
                    .and_then(|c| c.call(daemon::proto::Op::Get { t: t.clone() }).ok())
                    .and_then(|v| v["foreground"].as_str().map(String::from))
                    .into_iter()
                    .collect();
            }
            Action::CloseSpace => {
                let Some(w) = win_ref!(self) else {
                    return Vec::new();
                };
                return in_tabs(w.book.tabs_of(w.book.current_space()));
            }
            Action::CloseWindow => self.active.into_iter().collect(),
            Action::CloseAllWindows | Action::Quit => {
                self.open_windows().map(|(id, _)| *id).collect()
            }
            _ => return Vec::new(),
        };
        // Quitting with a saved session keeps core terminals running (the
        // relaunch reattaches them): only local programs end.
        let keeps =
            matches!(action, Action::Quit) && session::enabled(&self.user.config.window_save_state);
        windows
            .iter()
            .filter_map(|id| Some((self.wins.get(id)?, Some(*id) == self.quick)))
            .flat_map(|(w, quick)| w.panes.values().map(move |p| (p, quick)))
            .filter(|(p, quick)| !keeps || *quick || p.pty.core_id().is_none())
            .filter_map(|(p, _)| p.pty.running_program())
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
        let (title, info, button) = if matches!(action, Action::StopTerminal(_)) {
            (
                format!("{what} is still running."),
                "Stopping the terminal will end it.".to_string(),
                "Stop",
            )
        } else if matches!(action, Action::StopBackground) {
            (
                format!("Stop {} background terminal(s)?", names.len()),
                format!("{what}: their programs will end."),
                "Stop All",
            )
        } else {
            (
                format!("{what} is still running."),
                "Closing will end it.".to_string(),
                "Close",
            )
        };
        os::confirm_sheet(&w.window, &title, &info, button, move || {
            let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action.clone()));
        });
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
                os::activate_app();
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
        let Ok(id) = self.open_window(event_loop, cwd, Some((pos, size))) else {
            return false;
        };
        self.quick = Some(id);
        if let Some(w) = self.wins.get_mut(&id) {
            w.has_focus = false; // set for real by WindowEvent::Focused
            w.window.focus_window();
        }
        os::activate_app();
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
    /// A text-field editing key (macOS and readline), if `event` is one.
    fn edit_key(&self, event: &KeyEvent) -> Option<palette::Edit> {
        use palette::Edit;
        use winit::keyboard::NamedKey;
        let (cmd, ctrl, alt) = (
            self.modifiers.super_key(),
            self.modifiers.control_key(),
            self.modifiers.alt_key(),
        );
        let ch = input::physical_char(event.physical_key);
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        match (named, ch) {
            (Some(NamedKey::ArrowLeft), _) if cmd => Some(Edit::Home),
            (Some(NamedKey::ArrowRight), _) if cmd => Some(Edit::End),
            (Some(NamedKey::Backspace), _) if cmd => Some(Edit::KillToStart),
            (Some(NamedKey::ArrowLeft), _) if alt => Some(Edit::WordLeft),
            (Some(NamedKey::ArrowRight), _) if alt => Some(Edit::WordRight),
            (Some(NamedKey::Backspace), _) if alt || ctrl => Some(Edit::DeleteWordBack),
            (Some(NamedKey::ArrowLeft), _) => Some(Edit::Left),
            (Some(NamedKey::ArrowRight), _) => Some(Edit::Right),
            (Some(NamedKey::Home), _) => Some(Edit::Home),
            (Some(NamedKey::End), _) => Some(Edit::End),
            (Some(NamedKey::Backspace), _) => Some(Edit::Backspace),
            (Some(NamedKey::Delete), _) => Some(Edit::Delete),
            (_, Some(c)) if ctrl && !cmd => match c {
                'a' => Some(Edit::Home),
                'e' => Some(Edit::End),
                'b' => Some(Edit::Left),
                'f' => Some(Edit::Right),
                'w' => Some(Edit::DeleteWordBack),
                'u' => Some(Edit::KillToStart),
                'k' => Some(Edit::KillToEnd),
                'y' => Some(Edit::Yank),
                'h' => Some(Edit::Backspace),
                'd' => Some(Edit::Delete),
                _ => None,
            },
            (_, Some(c)) if alt && !cmd => match c {
                'b' => Some(Edit::WordLeft),
                'f' => Some(Edit::WordRight),
                'd' => Some(Edit::DeleteWordForward),
                _ => None,
            },
            _ => None,
        }
    }

    fn palette_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let (cmd, ctrl) = (self.modifiers.super_key(), self.modifiers.control_key());
        let ch = input::physical_char(event.physical_key);
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        let edit = self.edit_key(event);
        let Some(w) = win!(self) else { return false };
        let Some(pal) = &mut w.palette else {
            return false;
        };
        if let Some(e) = edit {
            pal.edit(e);
            w.window.request_redraw();
            self.palette_typed();
            return true;
        }
        if self.modifiers.alt_key()
            && named == Some(NamedKey::Enter)
            && let Some(keys) = &pal.keys
        {
            let chosen = pal.key_hits().get(pal.selected).map(|&i| keys[i].0.clone());
            if let Some(chosen) = chosen {
                w.palette = None;
                self.show_shortcut(event_loop, &chosen);
            }
            return true;
        }
        if cmd && named == Some(NamedKey::Enter) && pal.list == palette::List::Sources {
            self.source_at_once();
            return true;
        }
        if cmd {
            // Cmd+V pastes into the palette's text.
            if ch == Some('v')
                && let Some(text) = pbpaste()
            {
                pal.insert(&text.replace(['\n', '\r'], " "));
                w.window.request_redraw();
                self.palette_typed();
                return true;
            }
            return false; // Cmd shortcuts still work (and Cmd+Shift+P closes it).
        }
        let count = self.palette_len();
        let Some(w) = win!(self) else { return false };
        let Some(pal) = &mut w.palette else {
            return false;
        };
        match named {
            Some(NamedKey::Escape) => w.close_palette(),
            Some(NamedKey::ArrowDown) => {
                pal.selected = (pal.selected + 1).min(count.saturating_sub(1));
            }
            Some(NamedKey::ArrowUp) => pal.selected = pal.selected.saturating_sub(1),
            Some(NamedKey::PageDown) => {
                pal.selected = (pal.selected + 10).min(count.saturating_sub(1));
            }
            Some(NamedKey::PageUp) => pal.selected = pal.selected.saturating_sub(10),
            Some(NamedKey::Enter) => {
                self.palette_enter(event_loop);
                return true;
            }
            _ => {
                if !ctrl
                    && let Some(t) = event
                        .text
                        .as_deref()
                        .filter(|t| !t.chars().any(char::is_control))
                {
                    pal.insert(t);
                    self.palette_typed();
                    self.redraw_all();
                    return true;
                }
            }
        }
        w.window.request_redraw();
        true
    }

    /// How many rows the open palette lists.
    fn palette_len(&self) -> usize {
        let Some(pal) = win_ref!(self).and_then(|w| w.palette.as_ref()) else {
            return 0;
        };
        if pal.ask.is_some() {
            0
        } else if pal.places.is_some() {
            pal.place_hits().len()
        } else if pal.keys.is_some() {
            pal.key_hits().len()
        } else {
            palette::filter(&self.palette_entries, &pal.query).len()
        }
    }

    /// Runs the palette's selected row (Enter, or a click on a row).
    fn palette_enter(&mut self, event_loop: &ActiveEventLoop) {
        let entries = &self.palette_entries;
        let Some(w) = win!(self) else { return };
        let Some(mut pal) = w.palette.take() else {
            return;
        };
        w.window.request_redraw();
        let mut run = None;
        let mut jump = None;
        let mut jump_tab = None;
        if let Some(ask) = pal.ask.take() {
            self.answer(ask.then, std::mem::take(&mut pal.query));
            return;
        } else if let Some(places) = &pal.places {
            jump = pal.place_hits().get(pal.selected).map(|&i| {
                jump_tab = places[i].tab;
                places[i].to.clone()
            });
            // Adding a machine: what was typed, when nothing matches.
            if jump.is_none() && !pal.query.trim().is_empty() {
                jump = pal.typed.map(|to| to(pal.query.trim()));
            }
        } else if let Some(keys) = &pal.keys {
            run = pal.key_hits().get(pal.selected).map(|&i| keys[i].2.clone());
        } else {
            run = palette::filter(entries, &pal.query)
                .get(pal.selected)
                .map(|&i| entries[i].1.clone());
        }
        if let Some(action) = run {
            self.perform(event_loop, &action);
        }
        if let Some(to) = jump {
            let to = match to {
                sidebar::Click::Window(w) => {
                    sidebar::Click::Window((w, jump_tab.unwrap_or_default()))
                }
                sidebar::Click::Pane(w, p) => sidebar::Click::Pane((w, 0), p),
                sidebar::Click::Terminal(t) => sidebar::Click::Terminal(t),
                sidebar::Click::NewSpace => sidebar::Click::NewSpace,
                sidebar::Click::Archived => sidebar::Click::Archived,
                sidebar::Click::Member(s, p) => sidebar::Click::Member(s, p),
                sidebar::Click::Folder(f) => sidebar::Click::Folder(f),
                sidebar::Click::Chat(a, d) => sidebar::Click::Chat(a, d),
                sidebar::Click::From(what) => sidebar::Click::From(what),
                sidebar::Click::Act(a) => sidebar::Click::Act(a),
                sidebar::Click::Link(l) => sidebar::Click::Link(l),
                sidebar::Click::Machine(m) => sidebar::Click::Machine(m),
                sidebar::Click::AddMachine => sidebar::Click::AddMachine,
                sidebar::Click::StopTerminal(t) => sidebar::Click::StopTerminal(t),
                sidebar::Click::StopBackground => sidebar::Click::StopBackground,
                sidebar::Click::ToggleTools => sidebar::Click::ToggleTools,
                sidebar::Click::AgentActivity => sidebar::Click::AgentActivity,
                sidebar::Click::NewAgent => sidebar::Click::NewAgent,
                sidebar::Click::Open(t) => sidebar::Click::Open(t),
                sidebar::Click::CloseSpace(w) => sidebar::Click::CloseSpace((w, 0)),
                sidebar::Click::ToggleSpace(w) => sidebar::Click::ToggleSpace((w, 0)),
                sidebar::Click::NewTabIn(w) => sidebar::Click::NewTabIn((w, 0)),
                sidebar::Click::CloseTab(w) => sidebar::Click::CloseTab((w, 0)),
                sidebar::Click::ToggleTab(w) => sidebar::Click::ToggleTab((w, 0)),
                sidebar::Click::ClosePane(w, p) => sidebar::Click::ClosePane((w, 0), p),
            };
            self.sidebar_click(event_loop, to);
        }
    }

    /// A new tab in the active window (in a new space if `new_space`),
    /// running a shell in `cwd` or showing core terminal `attach`.
    fn new_tab(
        &mut self,
        cwd: PathBuf,
        attach: Option<String>,
        new_space: bool,
    ) -> Result<PaneId, String> {
        let (cols, rows) = {
            let w = win_ref!(self).ok_or("no window")?;
            let area = w.area();
            w.renderer.grid_size(area.w, area.h)
        };
        self.local_next = new_space;
        let made = self.pane_or_shell(cols, rows, cwd.clone(), attach);
        self.local_next = false;
        let (id, pane) = made?;
        self.add_tab(id, pane, new_space);
        // A new space remembers the folder it was made in (its name).
        if new_space
            && let Some(w) = win!(self)
            && let Some(sp) = w.book.space_mut(w.book.current_space())
            && sp.dir.is_none()
        {
            sp.dir = Some(cwd);
        }
        Ok(id)
    }

    /// Shows an existing pane as a new tab of the active window.
    fn add_tab(&mut self, id: PaneId, pane: Pane, new_space: bool) {
        let Some(w) = win!(self) else { return };
        let root = Self::pane_cwd(&pane).or_else(|| pane.launch.cwd.as_deref().map(PathBuf::from));
        let env = pane.launch.env.clone();
        w.panes.insert(id, pane);
        // An empty window: the new tab gets a fresh space and the ghost
        // tab (with its space) goes.
        let ghost = w.empty.then_some(w.book.current);
        let new_space = new_space || ghost.is_some();
        let tid = if new_space {
            w.book.insert_space(None, TabState::new(id)).1
        } else {
            let space = w.book.current_space();
            w.book.insert(space, TabState::new(id))
        };
        if new_space
            && let Some(sid) = w.book.tab(tid).map(|t| t.space)
            && let Some(space) = w.book.space_mut(sid)
        {
            space.dir = root;
            space.env = env;
        }
        w.show_tab(tid);
        if let Some(g) = ghost {
            w.book.remove_parked(g);
            w.empty = false;
            w.window.set_visible(true);
        }
        let space = w.book.current_space();
        w.drop_ghosts(space);
        self.redraw_all();
    }

    /// Closes tab `tid` of window `wid` with its panes. `undoable`: by the
    /// user, so it is kept (programs running) for `undo_timeout`.
    /// `keep_space`: a space's last tab leaves the space open and empty (a
    /// space is a project folder; only closing the space removes it).
    /// Otherwise the window's last tab closes the window.
    fn close_tab(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        tid: workspace::TabId,
        undoable: bool,
        keep_space: bool,
    ) {
        let until = self.undo_deadline().filter(|_| undoable);
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        if w.book.tab(tid).is_none() {
            return;
        }
        let space = w.book.tab(tid).map_or(0, |t| t.space);
        if keep_space && !w.empty && w.book.tabs_of(space).len() == 1 {
            if !w.is_ghost(tid) {
                self.ghost_tab(wid, tid, until);
            }
            return;
        }
        if w.book.tabs.len() == 1 {
            // The last window's last tab: the window stays, empty.
            let last = Some(wid) != self.quick && self.regular_windows().all(|(id, _)| *id == wid);
            if last {
                self.empty_window(wid);
            } else if undoable {
                self.close_window_undoable(event_loop, wid);
            } else {
                self.close_window(event_loop, wid);
            }
            return;
        }
        let space = w.book.tab(tid).map_or(0, |t| t.space);
        let state = if tid == w.book.current {
            let state = w.take_tab();
            match w.book.remove_current() {
                Some((_, next)) => {
                    w.put_tab(next);
                    if let Some(p) = w.panes.get_mut(&w.focused)
                        && w.has_focus
                    {
                        send_focus(p, true);
                    }
                }
                None => return,
            }
            w.after_tab_change();
            state
        } else {
            let Some(state) = w.book.remove_parked(tid) else {
                return;
            };
            w.window.request_redraw();
            state
        };
        let panes: Vec<(PaneId, Pane)> = state
            .layout
            .panes()
            .into_iter()
            .filter_map(|p| Some((p, w.panes.remove(&p)?)))
            .collect();
        if self
            .drag
            .is_some_and(|(p, _)| panes.iter().any(|(q, _)| *q == p))
        {
            self.drag = None;
        }
        if let Some(until) = until {
            self.tab_stash.insert(
                (wid, tid),
                StashedTab {
                    space,
                    state,
                    panes,
                    until,
                },
            );
            self.undo.push(Undoable::Tab(wid, tid));
            self.redo.clear();
        }
        self.redraw_all();
    }

    /// Empties tab `tid` (a space's last): its panes end (or wait for
    /// Undo until `until`), the tab stays as the space's placeholder, so
    /// the space shows "no terminals" with buttons.
    fn ghost_tab(&mut self, wid: WindowId, tid: workspace::TabId, until: Option<Instant>) {
        let ghost = self.next_id;
        self.next_id += 1;
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        let space = w.book.tab(tid).map_or(0, |t| t.space);
        if let Some(dir) = w.space_cwd(space)
            && let Some(s) = w.book.space_mut(space)
        {
            s.dir = Some(dir);
        }
        let state = if tid == w.book.current {
            let state = w.take_tab();
            w.put_tab(TabState::new(ghost));
            w.after_tab_change();
            state
        } else {
            let Some((_, t)) = w.book.parked_mut().find(|(t, _)| *t == tid) else {
                return;
            };
            std::mem::replace(t, TabState::new(ghost))
        };
        let panes: Vec<(PaneId, Pane)> = state
            .layout
            .panes()
            .into_iter()
            .filter_map(|p| Some((p, w.panes.remove(&p)?)))
            .collect();
        if self
            .drag
            .is_some_and(|(p, _)| panes.iter().any(|(q, _)| *q == p))
        {
            self.drag = None;
        }
        if let Some(until) = until {
            self.tab_stash.insert(
                (wid, tid),
                StashedTab {
                    space,
                    state,
                    panes,
                    until,
                },
            );
            self.undo.push(Undoable::Tab(wid, tid));
            self.redo.clear();
        }
        self.redraw_all();
    }

    /// Moves the shown tab (its panes keep running) into a window of its
    /// own. Not for a window's only tab.
    fn move_tab_to_new_window(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(w) = win!(self) else { return false };
        if w.book.tabs.len() < 2 {
            return false;
        }
        let state = w.take_tab();
        let Some((_, next)) = w.book.remove_current() else {
            w.put_tab(state);
            return false;
        };
        w.put_tab(next);
        w.after_tab_change();
        let panes: Vec<(PaneId, Pane)> = state
            .layout
            .panes()
            .into_iter()
            .filter_map(|p| Some((p, w.panes.remove(&p)?)))
            .collect();
        let cwd = self.user.config.start_dir();
        self.adopt_next = Some((state, panes));
        let from = self.active;
        let ok = self.open_window(event_loop, cwd, None);
        if let Err(e) = &ok {
            eprintln!("ring: move tab to a new window: {e}");
            // No window: the tab goes back where it was.
            if let Some((state, panes)) = self.adopt_next.take()
                && let Some(w) = from.and_then(|f| self.wins.get_mut(&f))
            {
                w.panes.extend(panes);
                let space = w.book.current_space();
                let tid = w.book.insert(space, state);
                w.show_tab(tid);
            }
        }
        if let Some(w) = win!(self) {
            w.update_title();
        }
        self.redraw_all();
        ok.is_ok()
    }

    /// Brings a closed tab back into its window (and space, if it still
    /// exists). Returns its new id.
    fn restore_tab(&mut self, wid: WindowId, tid: workspace::TabId) -> Option<workspace::TabId> {
        let w = self
            .wins
            .get_mut(&wid)
            .filter(|w| w.closed_until.is_none())?;
        let st = self.tab_stash.remove(&(wid, tid))?;
        let space = if w.book.space(st.space).is_some() {
            st.space
        } else {
            w.book.current_space()
        };
        w.panes.extend(st.panes);
        let new = w.book.insert(space, st.state);
        w.show_tab(new);
        w.drop_ghosts(space);
        w.relayout();
        if !no_activate() {
            w.window.focus_window();
        }
        self.active = Some(wid);
        self.redraw_all();
        Some(new)
    }

    /// Undo: brings back the last thing closed that still exists.
    fn undo_close(&mut self) -> bool {
        while let Some(item) = self.undo.pop() {
            let restored = match item {
                Undoable::Window(id) => self.restore_window(id).then_some(item),
                Undoable::Pane(id) => self.restore_pane(id).then_some(item),
                Undoable::Tab(w, t) => self.restore_tab(w, t).map(|t| Undoable::Tab(w, t)),
            };
            if let Some(item) = restored {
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
            Undoable::Tab(w, t) => self.close_tab(event_loop, w, t, true, true),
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
        w.window.set_visible(true);
        if !no_activate() {
            w.window.focus_window();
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
        if !no_activate() {
            w.window.focus_window();
        }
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
        self.tab_stash.retain(|_, st| st.until > now);
        let windows = self.wins.values().filter_map(|w| w.closed_until);
        let panes = self.stash.values().map(|st| st.until);
        let tabs = self.tab_stash.values().map(|st| st.until);
        windows.chain(panes).chain(tabs).min()
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, id: WindowId) {
        let quick = self.quick == Some(id);
        let others: Vec<WindowId> = self
            .regular_windows()
            .filter(|(w, _)| **w != id)
            .map(|(w, _)| *w)
            .collect();
        // The last window: its spaces (projects) stay, it only hides.
        if !quick && others.is_empty() && self.wins.contains_key(&id) {
            self.retire_window(event_loop, id);
            return;
        }
        let moved = if quick {
            Vec::new()
        } else {
            self.wins.get(&id).map(Win::projects).unwrap_or_default()
        };
        if self.wins.remove(&id).is_none() {
            return;
        }
        // Its spaces go on in another window, without terminals.
        let target = others
            .iter()
            .copied()
            .max_by_key(|w| self.wins.get(w).map(|w| w.ns_id));
        if let Some(target) = target {
            let open = self.all_projects();
            self.add_project_spaces(target, &projects::missing(&moved, &open));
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
        self.sync_projects(true);
    }

    /// Closes the last window the way a project app does: every terminal
    /// ends, every space stays (without terminals), the window hides.
    fn retire_window(&mut self, event_loop: &ActiveEventLoop, wid: WindowId) {
        let tabs: Vec<workspace::TabId> = match self.wins.get(&wid) {
            Some(w) => w.book.tabs.iter().map(|t| t.id).collect(),
            None => return,
        };
        for t in tabs {
            self.close_tab(event_loop, wid, t, false, true);
        }
        if let Some(w) = self.wins.get_mut(&wid) {
            w.retired = !w.empty;
            w.window.set_visible(false);
        }
        self.forget_window(wid);
        self.sync_projects(true);
    }

    /// A retired window comes back (Dock icon, a new terminal).
    fn show_retired(&mut self, wid: WindowId) {
        if let Some(w) = self.wins.get_mut(&wid)
            && w.retired
        {
            w.retired = false;
            w.window.set_visible(true);
            w.window.focus_window();
        }
    }

    /// The spaces of every window (not the quick terminal), as projects.
    fn all_projects(&self) -> Vec<projects::Project> {
        let mut wins: Vec<&Win> = self
            .wins
            .iter()
            .filter(|(id, _)| Some(**id) != self.quick)
            .map(|(_, w)| w)
            .collect();
        wins.sort_by_key(|w| w.ns_id);
        projects::dedup(wins.iter().flat_map(|w| w.projects()).collect())
    }

    /// Adds `list` to window `wid` as spaces without terminals.
    fn add_project_spaces(&mut self, wid: WindowId, list: &[projects::Project]) {
        // Each goes right after the current space, so add them backwards.
        for p in list.iter().rev() {
            let ghost = self.next_id;
            self.next_id += 1;
            let Some(w) = self.wins.get_mut(&wid) else {
                return;
            };
            if w.empty {
                return;
            }
            let (sid, _) = w.book.insert_space(p.name.clone(), TabState::new(ghost));
            if let Some(sp) = w.book.space_mut(sid) {
                sp.dir = Some(PathBuf::from(&p.dir));
                sp.machine = p.machine.clone();
                sp.preset = p.preset.clone();
                sp.asleep = p.asleep.clone();
                sp.pinned = p.pinned;
                sp.env = p.env.clone();
            }
            w.book.arrange();
        }
        self.redraw_all();
    }

    /// Writes spaces.toml when the spaces changed (checked at most once a
    /// second unless `now`).
    fn sync_projects(&mut self, now: bool) {
        if !self.projects_ready
            || (!now && self.projects_checked.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.projects_checked = Instant::now();
        let list = self.all_projects();
        if list != self.projects_saved {
            if let Err(e) = projects::save(&projects::path(), &list) {
                eprintln!("ring: saving spaces: {e}");
            }
            self.projects_saved = list;
        }
    }

    /// At launch: saved spaces that no window has come back in the first
    /// window, without terminals.
    fn place_saved_projects(&mut self) {
        let saved = projects::load(&projects::path());
        let first = self
            .regular_windows()
            .min_by_key(|(_, w)| w.ns_id)
            .map(|(id, _)| *id);
        if let Some(wid) = first {
            let open = self.all_projects();
            self.add_project_spaces(wid, &projects::missing(&saved, &open));
        }
        self.projects_ready = true;
        self.sync_projects(true);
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

    /// Puts a restored window where it was: on its display if that is
    /// still there (else the main one, inside it), then zoomed or full
    /// screen as it was.
    fn place_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        saved: &session::SavedWindow,
    ) {
        let displays: Vec<(String, session::Frame)> = event_loop
            .primary_monitor()
            .into_iter()
            .chain(event_loop.available_monitors())
            .map(|m| {
                let scale = m.scale_factor();
                let pos = m.position().to_logical::<f64>(scale);
                let size = m.size().to_logical::<f64>(scale);
                let frame = session::Frame {
                    x: pos.x,
                    y: pos.y,
                    width: size.width,
                    height: size.height,
                };
                (m.name().unwrap_or_default(), frame)
            })
            .collect();
        let want = session::Frame {
            x: saved.x,
            y: saved.y,
            width: saved.width,
            height: saved.height,
        };
        let frame = session::place(want, saved.display.as_deref(), &displays).unwrap_or(want);
        let Some(w) = self.wins.get_mut(&id) else {
            return;
        };
        w.window
            .set_outer_position(LogicalPosition::new(frame.x, frame.y));
        let _ = w
            .window
            .request_inner_size(LogicalSize::new(frame.width, frame.height));
        w.normal_frame = Some(frame);
        if saved.fullscreen {
            w.fullscreen_at = Some(Instant::now() + FULLSCREEN_DELAY);
        } else if saved.maximized {
            w.window.set_maximized(true);
        }
    }

    /// `ring window`: every open window with its spaces, tabs and panes
    /// (ids, titles, folders, core terminals, agent status).
    fn window_state(&self) -> serde_json::Value {
        use serde_json::json;
        let mut wins: Vec<(&WindowId, &Win)> = self.regular_windows().collect();
        wins.sort_by_key(|(_, w)| w.ns_id);
        let windows: Vec<serde_json::Value> = wins
            .into_iter()
            .enumerate()
            .map(|(wi, (wid, w))| {
                let scale = w.window.scale_factor();
                let pos = w
                    .window
                    .outer_position()
                    .map(|p| p.to_logical::<f64>(scale))
                    .unwrap_or(LogicalPosition::new(0.0, 0.0));
                let size = w.window.inner_size().to_logical::<f64>(scale);
                let pane_json = |pid: PaneId, focused: PaneId| {
                    let p = w.panes.get(&pid);
                    json!({
                        "id": pid,
                        "terminal": p.and_then(|p| p.pty.core_id()),
                        "title": p.map(Pane::title),
                        "cwd": p.and_then(App::pane_cwd).map(|d| d.to_string_lossy().into_owned()),
                        "focused": pid == focused,
                        "read_only": p.is_some_and(|p| p.read_only),
                        "floating": w.layout.is_floating(pid)
                            || w.book.parked().any(|(_, t)| t.layout.is_floating(pid)),
                        "status": p.and_then(|p| p.status.as_ref()).map(|s| json!({
                            "state": s.state,
                            "app": s.app,
                        })),
                    })
                };
                let spaces: Vec<serde_json::Value> = w
                    .book
                    .spaces
                    .iter()
                    .enumerate()
                    .map(|(si, sp)| {
                        let tabs: Vec<serde_json::Value> = w
                            .book
                            .tabs_of(sp.id)
                            .into_iter()
                            .filter(|t| !w.is_ghost(*t))
                            .map(|tid| {
                                let current = tid == w.book.current;
                                let (focused, zoomed) = if current {
                                    (w.focused, w.zoomed)
                                } else {
                                    w.book
                                        .parked()
                                        .find(|(t, _)| *t == tid)
                                        .map(|(_, t)| (t.focused, t.zoomed))
                                        .unwrap_or((0, false))
                                };
                                json!({
                                    "id": tid,
                                    "title": w.tab_title(tid),
                                    "current": current,
                                    "zoomed": zoomed,
                                    "panes": w.panes_of_tab(tid).into_iter()
                                        .map(|p| pane_json(p, focused)).collect::<Vec<_>>(),
                                })
                            })
                            .collect();
                        json!({
                            "id": sp.id,
                            "index": si + 1,
                            "name": w.space_label(sp.id),
                            "dir": w.space_cwd(sp.id).map(|d| d.to_string_lossy().into_owned()),
                            "machine": sp.machine,
                            "preset": sp.preset,
                            "parent": sp.parent,
                            "current": sp.id == w.book.current_space(),
                            "tabs": tabs,
                        })
                    })
                    .collect();
                json!({
                    "index": wi + 1,
                    "id": w.ns_id,
                    "focused": Some(*wid) == self.key_win,
                    "hidden": w.retired,
                    "empty": w.empty,
                    "frame": {"x": pos.x, "y": pos.y, "width": size.width, "height": size.height},
                    "spaces": spaces,
                })
            })
            .collect();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "windows": windows,
        })
    }

    /// All open windows (not the quick terminal) as a saved session.
    fn session(&self) -> session::Session {
        let mut windows = Vec::new();
        // Stable order: windows by their AppKit number.
        let mut ids: Vec<(usize, WindowId)> = self
            .open_windows()
            .filter(|(id, _)| Some(**id) != self.quick)
            .map(|(id, w)| (w.ns_id, *id))
            .collect();
        ids.sort();
        let home = self.user.config.start_dir();
        for (_, id) in ids {
            let w = &self.wins[&id];
            let fullscreen = w.window.fullscreen().is_some();
            let maximized = !fullscreen && w.window.is_maximized();
            let frame = if fullscreen || maximized {
                w.normal_frame.unwrap_or_else(|| w.frame())
            } else {
                w.frame()
            };
            let display = w.window.current_monitor().and_then(|m| m.name());
            let keep_history = self.user.config.scrollback_restore;
            let leaf = |pid: PaneId| session::Leaf {
                history: w
                    .panes
                    .get(&pid)
                    .filter(|_| keep_history)
                    .and_then(|p| session::save_history(&format!("p{pid}"), &p.term.history())),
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
                chat: w.panes.get(&pid).and_then(saved_program),
            };
            let mut tabs = Vec::new();
            let mut spaces = Vec::new();
            let mut selected = 0;
            for (si, space) in w.book.spaces.iter().enumerate() {
                spaces.push(session::SavedSpace {
                    env: space.env.clone(),
                    name: space.name.clone(),
                    parent: space
                        .parent
                        .and_then(|p| w.book.spaces.iter().position(|s| s.id == p)),
                    machine: space.machine.clone(),
                    preset: space.preset.clone(),
                    dir: space.dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
                    collapsed: space.collapsed,
                    muted: space.muted,
                    pinned: space.pinned,
                    asleep: space.asleep.clone(),
                });
                for tid in w.book.tabs_of(space.id) {
                    let (layout, focused, title) = if tid == w.book.current {
                        selected = tabs.len();
                        (&w.layout, w.focused, w.title_override.clone())
                    } else {
                        let Some((_, t)) = w.book.parked().find(|(t, _)| *t == tid) else {
                            continue;
                        };
                        (&t.layout, t.focused, t.title_override.clone())
                    };
                    let shape = layout.tree();
                    // Leaves in reading order: the focused pane and the
                    // floating ones are saved by their place in it.
                    let order: Vec<PaneId> = shape.leaves().into_iter().copied().collect();
                    let index = |p: PaneId| order.iter().position(|o| *o == p);
                    let floating = layout
                        .floating
                        .iter()
                        .filter_map(|f| {
                            Some(session::SavedFloat {
                                pane: index(f.pane)?,
                                x: f.x,
                                y: f.y,
                                w: f.w,
                                h: f.h,
                            })
                        })
                        .collect();
                    let tree = shape.map(&mut |pid| leaf(pid));
                    tabs.push(session::SavedTab {
                        title,
                        layout: session::SavedNode::from_tree(&tree),
                        focused: index(focused).unwrap_or(0),
                        space: si,
                        empty: w.is_ghost(tid),
                        floating,
                    });
                }
            }
            windows.push(session::SavedWindow {
                space: None,
                spaces,
                x: frame.x,
                y: frame.y,
                width: frame.width,
                height: frame.height,
                display,
                maximized,
                fullscreen,
                tabs,
                selected,
            });
        }
        session::Session { windows }
    }

    /// Reopens saved windows, spaces, tabs and splits (fresh shells in the
    /// saved folders, or their core terminals). False if nothing opened.
    fn restore_session(&mut self, event_loop: &ActiveEventLoop, s: session::Session) -> bool {
        let home = self.user.config.start_dir();
        let folder = |cwd: String| {
            let p = PathBuf::from(cwd);
            if p.is_dir() { p } else { home.clone() }
        };
        let mut any = false;
        for saved in s.windows {
            let name_of = |i: usize| {
                saved
                    .spaces
                    .get(i)
                    .and_then(|s| s.name.clone())
                    .or_else(|| (i == 0).then(|| saved.space.clone()).flatten())
            };
            // Where the window goes (`saved.tabs` is used up below).
            let place = session::SavedWindow {
                tabs: Vec::new(),
                spaces: Vec::new(),
                space: None,
                display: saved.display.clone(),
                ..saved
            };
            let mut wid: Option<WindowId> = None;
            let mut last_space = None;
            let mut shown = Vec::new();
            // Saved space index -> the space made for it.
            let mut made: HashMap<usize, workspace::SpaceId> = HashMap::new();
            for tab in saved.tabs {
                let tree = tab
                    .layout
                    .to_tree()
                    .map(&mut |l| (folder(l.cwd), l.terminal, l.history, l.chat));
                let leaves: Vec<SavedPane> = tree.leaves().into_iter().cloned().collect();
                let (cwd, attach, history, chat) = leaves[0].clone();
                self.history_next = history.as_deref().and_then(session::read_history);
                self.chat_next = chat.as_deref().map(chat_words);
                // Panes of a machine space start ssh again (unless their
                // core terminal still runs).
                let machine = saved.spaces.get(tab.space).and_then(|s| s.machine.clone());
                let saved_dir = saved
                    .spaces
                    .get(tab.space)
                    .and_then(|s| s.dir.clone())
                    .map(PathBuf::from);
                let saved_env = saved
                    .spaces
                    .get(tab.space)
                    .map(|s| s.env.clone())
                    .unwrap_or_default();
                // A space with no terminals comes back without a shell.
                if tab.empty
                    && let Some(id) = wid
                    && let Some(w) = self.wins.get_mut(&id)
                {
                    let ghost = self.next_id;
                    self.next_id += 1;
                    let new_space = last_space != Some(tab.space);
                    let tid = if new_space {
                        w.book.insert_space(None, TabState::new(ghost)).1
                    } else {
                        let sid = w.book.current_space();
                        w.book.insert(sid, TabState::new(ghost))
                    };
                    w.show_tab(tid);
                    let sid = w.book.current_space();
                    if new_space {
                        made.insert(tab.space, sid);
                    }
                    if let Some(sp) = w.book.space_mut(sid) {
                        if new_space {
                            sp.name = name_of(tab.space);
                            sp.machine = machine.clone();
                            sp.preset = saved.spaces.get(tab.space).and_then(|s| s.preset.clone());
                            sp.collapsed = saved.spaces.get(tab.space).is_some_and(|s| s.collapsed);
                            sp.muted = saved.spaces.get(tab.space).is_some_and(|s| s.muted);
                            sp.pinned = saved.spaces.get(tab.space).is_some_and(|s| s.pinned);
                            sp.asleep = saved.spaces.get(tab.space).and_then(|s| s.asleep.clone());
                        }
                        sp.dir = saved_dir.clone().or_else(|| Some(cwd.clone()));
                        sp.env = saved_env.clone();
                    }
                    last_space = Some(tab.space);
                    shown.push(tid);
                    continue;
                }
                self.machine_next = machine.clone();
                self.env_next = Some(saved_env.clone());
                match wid {
                    None => {
                        self.attach_next = attach;
                        let Ok(id) = self.open_window(event_loop, cwd.clone(), None) else {
                            self.env_next = None;
                            continue;
                        };
                        self.place_window(event_loop, id, &place);
                        wid = Some(id);
                    }
                    Some(id) => {
                        self.active = Some(id);
                        let new_space = last_space != Some(tab.space);
                        if let Err(e) = self.new_tab(cwd.clone(), attach, new_space) {
                            eprintln!("ring: restoring a tab: {e}");
                            self.env_next = None;
                            continue;
                        }
                    }
                }
                let Some(id) = wid else { continue };
                any = true;
                if last_space != Some(tab.space)
                    && let Some(w) = self.wins.get_mut(&id)
                {
                    let sid = w.book.current_space();
                    made.insert(tab.space, sid);
                    if let Some(sp) = w.book.space_mut(sid) {
                        sp.name = name_of(tab.space);
                        sp.machine = machine.clone();
                        sp.preset = saved.spaces.get(tab.space).and_then(|s| s.preset.clone());
                        sp.collapsed = saved.spaces.get(tab.space).is_some_and(|s| s.collapsed);
                        sp.muted = saved.spaces.get(tab.space).is_some_and(|s| s.muted);
                        sp.pinned = saved.spaces.get(tab.space).is_some_and(|s| s.pinned);
                        sp.asleep = saved.spaces.get(tab.space).and_then(|s| s.asleep.clone());
                        // Older sessions kept no folder: the first
                        // terminal's is the space's from now on (its name).
                        sp.dir = saved_dir.clone().or_else(|| Some(cwd.clone()));
                        sp.env = saved_env.clone();
                    }
                }
                last_space = Some(tab.space);
                if let Err(e) = self.fill_layout(id, &tree, tab.focused, &tab.floating) {
                    eprintln!("ring: restoring splits: {e}");
                }
                self.machine_next = None;
                self.env_next = None;
                // The window's first tab was a placeholder: it needed a
                // shell to open the window; that shell goes now.
                if tab.empty
                    && let Some(tid) = self.wins.get(&id).map(|w| w.book.current)
                {
                    self.ghost_tab(id, tid, None);
                    if let Some(w) = self.wins.get_mut(&id) {
                        let sid = w.book.current_space();
                        if let Some(sp) = w.book.space_mut(sid) {
                            sp.dir = saved_dir.clone().or(Some(cwd.clone()));
                        }
                    }
                }
                if let Some(w) = self.wins.get_mut(&id) {
                    w.title_override = tab.title;
                    w.update_title();
                    shown.push(w.book.current);
                }
            }
            if let Some(id) = wid
                && let Some(w) = self.wins.get_mut(&id)
            {
                // Worktree spaces back under their parents.
                for (i, sp) in saved.spaces.iter().enumerate() {
                    if let (Some(&sid), Some(p)) = (made.get(&i), sp.parent)
                        && let Some(&psid) = made.get(&p)
                        && let Some(s) = w.book.space_mut(sid)
                    {
                        s.parent = Some(psid);
                    }
                }
                w.book.arrange();
                if let Some(t) = shown.get(saved.selected) {
                    w.show_tab(*t);
                }
                if !no_activate() {
                    w.window.focus_window();
                }
            }
        }
        self.machine_next = None;
        self.env_next = None;
        // Saved scrollbacks are shown once; the next Quit saves them anew.
        self.history_next = None;
        self.chat_next = None;
        session::clear_history();
        any
    }

    /// Gives a freshly opened window (one pane) the saved split `tree`:
    /// the first leaf is the existing pane, the rest get new shells.
    fn fill_layout(
        &mut self,
        wid: WindowId,
        tree: &Tree<SavedPane>,
        focused: usize,
        floating: &[session::SavedFloat],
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
        for (cwd, terminal, history, chat) in &leaves[1..] {
            self.history_next = history.as_deref().and_then(session::read_history);
            self.chat_next = chat.as_deref().map(chat_words);
            let (id, pane) = self.pane_or_shell(cols, rows, cwd.clone(), terminal.clone())?;
            ids.push(id);
            panes.push((id, pane));
        }
        let mut next = ids.iter().copied();
        let shaped = tree.clone().map(&mut |_| next.next().unwrap_or(first));
        let w = self.wins.get_mut(&wid).ok_or("window is gone")?;
        w.panes.extend(panes);
        w.layout = Layout::from_tree(&shaped);
        // Panes that floated float again where they were.
        for f in floating {
            if let Some(&pane) = ids.get(f.pane) {
                w.layout.float_at(pane, f.x, f.y, f.w, f.h);
            }
        }
        w.focused = ids.get(focused).copied().unwrap_or(first);
        w.relayout();
        w.window.request_redraw();
        Ok(())
    }

    /// Shows tab `index` (0-based, clamped) of the active window's
    /// current space.
    fn goto_tab(&mut self, index: TabTarget) -> bool {
        let Some(w) = win!(self) else { return false };
        let tabs = w.book.tabs_of(w.book.current_space());
        let n = tabs.len();
        let cur = tabs.iter().position(|t| *t == w.book.current).unwrap_or(0);
        let to = match index {
            TabTarget::Index(i) => i.min(n - 1),
            TabTarget::Last => n - 1,
            TabTarget::Offset(d) => (cur as isize + d).rem_euclid(n as isize) as usize,
        };
        let shown = w.show_tab(tabs[to]);
        if shown {
            self.redraw_all();
        }
        shown
    }

    /// Shows another space of the active window.
    fn goto_space(&mut self, index: TabTarget) -> bool {
        let Some(w) = win!(self) else { return false };
        let n = w.book.spaces.len();
        let cur_space = w.book.current_space();
        let cur = w
            .book
            .spaces
            .iter()
            .position(|s| s.id == cur_space)
            .unwrap_or(0);
        let to = match index {
            TabTarget::Index(i) => i.min(n - 1),
            TabTarget::Last => n - 1,
            TabTarget::Offset(d) => (cur as isize + d).rem_euclid(n as isize) as usize,
        };
        let sid = w.book.spaces[to].id;
        let shown = w.book.space_tab(sid).is_some_and(|t| w.show_tab(t));
        if shown {
            self.redraw_all();
        }
        shown
    }

    /// Focuses the next/previous agent of the sidebar's AGENTS list.
    fn goto_agent(&mut self, delta: isize) -> bool {
        let Some(wid) = self.active else { return false };
        let agents: Vec<(WindowId, PaneId)> = self
            .sidebar_rows(wid)
            .into_iter()
            .filter_map(|r| match r.click {
                Some(sidebar::Click::Pane((w, _), p)) => Some((w, p)),
                _ => None,
            })
            .collect();
        if agents.is_empty() {
            return false;
        }
        let focused = win_ref!(self).map(|w| (wid, w.focused));
        let n = agents.len() as isize;
        let to = match agents.iter().position(|a| Some(*a) == focused) {
            Some(i) => (i as isize + delta).rem_euclid(n) as usize,
            None if delta < 0 => agents.len() - 1,
            None => 0,
        };
        let (w, p) = agents[to];
        if Some((w, p)) == focused {
            return false;
        }
        self.focus_window(w);
        if let Some(win) = self.wins.get_mut(&w) {
            win.reveal(p);
            win.side_agent = Some(p);
        }
        self.redraw_all();
        true
    }

    fn draw(&mut self) {
        let Some(wid) = self.active else { return };
        if self.wins.get(&wid).is_some_and(|w| w.occluded) {
            return;
        }
        if let Some(w) = self.wins.get_mut(&wid) {
            w.drawn_at = Some(Instant::now());
            w.output_next = None;
        }
        let side_moving = self.wins.get_mut(&wid).is_some_and(|w| w.settle_slide());
        let started = Instant::now();
        let gallery = self.settings_gallery(wid);
        if gallery {
            self.load_theme_cards();
        }
        // The Commands section lists commands.toml as it is now.
        let show_commands = self.settings_shows(wid, settings::COMMANDS);
        let settings_commands = if show_commands {
            quickcmd::load()
        } else {
            Vec::new()
        };
        let show_keys = self.settings_shows(wid, shortcuts::SECTION);
        if show_keys {
            self.load_shortcuts();
        }
        // Logos of what runs in each pane of this window.
        let pane_icons: HashMap<PaneId, &'static icons::Icon> = self
            .wins
            .get(&wid)
            .map(|w| {
                w.panes
                    .iter()
                    .filter_map(|(id, p)| Some((*id, pane_icon(p, &self.core_infos)?)))
                    .collect()
            })
            .unwrap_or_default();
        let side_rows = if self.wins.get(&wid).is_some_and(|w| w.sidebar_cols > 0) {
            self.sidebar_rows(wid)
        } else {
            Vec::new()
        };
        self.side_row_to_show(wid, &side_rows);
        let tip = self.tip_now(wid);
        let pane_tools: HashMap<PaneId, &'static str> = self
            .wins
            .get(&wid)
            .into_iter()
            .flat_map(|w| &w.panes)
            .filter_map(|(id, p)| Some((*id, tools::symbol(pane_tool(p, &self.core_infos)?)?)))
            .collect();
        let mouse = (self.mouse.x, self.mouse.y);
        let tick = self.tick();
        let now = Instant::now();
        let calm = os::reduce_motion();
        // Points to pixels, for how far panels move in.
        let scale = self.wins.get(&wid).map_or(1.0, |w| w.window.scale_factor());
        let pt = |v: f64| (v * scale).round() as isize;
        let status_items = tabstatus::parse(&self.user.config.tab_bar_status);
        let status_command = self.status_command.clone();
        // Only a space on an SSH machine shows a host: this Mac's own name
        // says nothing.
        let status_host = self
            .wins
            .get(&wid)
            .and_then(|w| w.book.space(w.book.current_space())?.machine.clone())
            .unwrap_or_default();
        let usage_now = self.usage.clone();
        let usage_cfg = {
            let c = &self.user.config;
            (
                c.usage_style != "text",
                c.usage_resets,
                c.usage_five_hour,
                c.usage_week,
                usage::shown(c),
            )
        };
        // The settings screen's rows: (title, help, value, kind).
        type SetRows = Vec<(&'static str, &'static str, String, settings::Kind)>;
        let settings_view: Option<(Vec<&'static str>, SetRows)> = self
            .wins
            .get(&wid)
            .and_then(|w| w.settings)
            .map(|(section, _)| {
                let sections = self.settings_sections();
                let titles = sections.iter().map(|s| s.title).collect();
                let rows = sections
                    .get(section)
                    .map(|s| {
                        s.items
                            .iter()
                            .map(|i| {
                                let v = settings::current(&self.user.config, i.key);
                                (i.title, i.help, v, i.kind.clone())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (titles, rows)
            });
        // An agent's toast (it has a pane) shows the agent's logo.
        type ToastView = (
            u64,
            String,
            String,
            sidebar::Tone,
            Option<&'static icons::Icon>,
            bool,
            Option<&'static str>,
        );
        let toast_list: Vec<ToastView> = self
            .toasts
            .iter()
            .map(|t| {
                let icon = t
                    .target
                    .and_then(|_| icons::find(t.title.split(' ').next().unwrap_or("")));
                (
                    t.id,
                    t.title.clone(),
                    t.body.clone(),
                    t.tone,
                    icon,
                    t.allow,
                    t.button,
                )
            })
            .collect();
        // The branch's pull request, above the changes.
        let changes_root = self
            .wins
            .get(&wid)
            .and_then(|w| w.changes.as_ref().filter(|v| !v.several())?.root.clone())
            .filter(|_| self.user.config.pull_request_status);
        let pull_request = changes_root.map_or(pr::brief::Found::Nothing, |r| self.pr_brief(&r));
        let repo_words = self.repo_words(wid);
        let Some(w) = win!(self) else { return };
        let size = w.window.inner_size();
        let (width, height) = (size.width as usize, size.height as usize);
        if width == 0 || height == 0 {
            return;
        }
        let gpu = w.presenter.scene();
        if !gpu {
            w.pixels.resize(width * height, 0);
        }
        let rects = w.rects();
        let focused_rect = w.rect_of(w.focused);
        let side_rect = w.sidebar_rect();
        let ghost_shown = w.shown_ghost();
        let asleep = w.asleep();
        let usage_rect = w.usage_rect();
        let bar_rect = w.tab_bar_rect();
        type BarTab = (
            workspace::TabId,
            String,
            Option<&'static str>,
            Option<&'static icons::Icon>,
            Option<&'static str>,
        );
        let bar_tabs: Vec<BarTab> = if bar_rect.is_some() && !w.empty {
            w.book
                .tabs_of(w.book.current_space())
                .into_iter()
                .filter(|t| !w.is_ghost(*t))
                .map(|t| {
                    let panes = w.panes_of_tab(t);
                    // The most urgent agent's logo, else the first.
                    let urgent = panes
                        .iter()
                        .filter_map(|id| Some((w.panes.get(id)?.badge()?.0, *id)))
                        .max_by_key(|(u, _)| *u)
                        .and_then(|(_, id)| pane_icons.get(&id).copied());
                    (
                        t,
                        w.tab_title(t),
                        w.mark_of(&panes).map(|b| b.1),
                        urgent.or_else(|| panes.iter().find_map(|id| pane_icons.get(id).copied())),
                        panes.iter().find_map(|id| pane_tools.get(id).copied()),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let bar_right = if bar_rect.is_some() {
            let space = if w.book.spaces.len() > 1 {
                w.space_label(w.book.current_space())
            } else {
                String::new()
            };
            let ctx = tabstatus::Ctx {
                zoomed: w.zoomed,
                space: &space,
                resources: &self.glance.total,
                awake: self.awake.is_some() || self.core_awake,
                command: &status_command,
                host: &status_host,
                now: unix_now(),
            };
            tabstatus::texts(&status_items, &ctx)
        } else {
            Vec::new()
        };
        let drop_now = w.drop.clone();
        let ghost_now = w.ghost.clone();
        // Pane headers: (pane, rect, title, folder, agent mark/tone/words).
        let head_h = w.header_px();
        // Terminal mode is just the terminal: no status over the text (the
        // window title still shows it).
        let bare = w.bare;
        let pane_area = w.area();
        let peek = w.peek;
        let peek_rect = w.peek_rect();
        let arranged = w.arranged();
        let panel_rect = |k: panels::Kind| arranged.rect(panel_block(k));
        let open_now = PANEL_KINDS.map(|k| w.panel(k).is_some());
        let panel_open =
            |k: panels::Kind| open_now[PANEL_KINDS.iter().position(|x| *x == k).unwrap_or(0)];
        // Under a peek, the tab shows through, faded.
        let under: Vec<(PaneId, Rect)> = if peek.is_some() {
            w.layout.rects(pane_area)
        } else {
            Vec::new()
        };
        type Head = (
            PaneId,
            Rect,
            String,
            String,
            Option<(&'static str, sidebar::Tone, String)>,
        );
        let heads: Vec<Head> = if head_h > 0 {
            w.frames()
                .into_iter()
                .filter_map(|(id, r)| {
                    let p = w.panes.get(&id)?;
                    let folder = App::pane_cwd(p)
                        .map(|c| sidebar::short_place(&c.to_string_lossy()))
                        .unwrap_or_default();
                    let agent = p.badge().map(|(_, m, words)| {
                        let words = words
                            .split_once(": ")
                            .map_or(words.clone(), |(_, w)| w.to_string());
                        (m, sidebar::mark_tone(m), words)
                    });
                    // The folder only when the title doesn't already say it.
                    let title = p.title();
                    let folder = if title.ends_with(&folder) {
                        String::new()
                    } else {
                        folder
                    };
                    Some((id, Rect { h: head_h, ..r }, title, folder, agent))
                })
                .collect()
        } else {
            Vec::new()
        };
        let spins = std::cell::Cell::new(
            heads
                .iter()
                .any(|h| h.4.as_ref().is_some_and(|a| a.1 == sidebar::Tone::Working))
                || bar_tabs.iter().any(|t| {
                    t.2.is_some_and(|m| sidebar::mark_tone(m) == sidebar::Tone::Working)
                }),
        );
        // Panes whose agent needs you get a colored frame.
        let frames = w.frames();
        let alerts: Vec<(PaneId, Rect)> = frames
            .iter()
            .filter(|(id, _)| {
                w.panes
                    .get(id)
                    // A chat asks in its own card.
                    .filter(|p| p.term.chat.is_none())
                    .and_then(|p| p.badge())
                    .is_some_and(|b| b.0 >= 3)
            })
            .copied()
            .collect();
        for p in w.panes.values_mut() {
            let (cw, ch, _) = w.renderer.cell_of(&p.term);
            p.term.set_cell_px((cw, ch));
            if p.term.chat.is_some() {
                let query = p.search.as_ref().map_or("", |s| &s.query);
                p.chat_view.borrow_mut().find(query);
            } else if let Some(search) = &mut p.search {
                search.refresh(&mut p.term);
            }
        }
        let dividers = if w.zoomed {
            Vec::new()
        } else {
            w.layout.dividers(w.area())
        };
        // The chat under the mouse (not under a menu or a list).
        let covered = w.popup.is_some() || w.palette.is_some() || w.settings.is_some();
        let chat_hover = (self.hover_ui.is_none() && !covered)
            .then(|| w.pane_at(mouse.0, mouse.1).map(|(id, _)| id))
            .flatten();
        let theme = &self.user.theme;
        let cfg = &self.user.config;
        let mut scene = std::mem::take(&mut w.scene);
        scene.reset(width, height);
        let mut frame = if gpu {
            Frame::scene(&mut scene)
        } else {
            Frame::pixels(&mut w.pixels[..], width, height)
        };
        let full = Rect {
            x: 0,
            y: 0,
            w: frame.width,
            h: frame.height,
        };
        frame.fill(full, 0, 0, frame.width, frame.height, theme.background);
        let glass_on = gpu && self.glass_ok && cfg.liquid_glass;
        for d in dividers {
            frame.fill(full, d.x, d.y, d.w, d.h, theme.split_divider);
        }
        for (id, rect) in &under {
            let Some(pane) = w.panes.get(id) else {
                continue;
            };
            let opts = DrawOptions {
                theme,
                cursor_shape: cfg.cursor_shape(),
                focused: false,
                opacity: 0.35,
                bold_is_bright: cfg.bold_is_bright,
                matches: &[],
                current_match: None,
                cursor_blink_off: true,
                ligatures: cfg.font_ligatures,
                link: None,
            };
            w.renderer.draw(&mut frame, *rect, &pane.term, &opts);
        }
        let several = rects.len() > 1;
        // Floating panes are drawn after the tiles and their headers.
        let floats: Vec<(PaneId, Rect)> = if w.zoomed || peek.is_some() {
            Vec::new()
        } else {
            rects
                .iter()
                .filter(|(id, _)| w.layout.is_floating(*id))
                .copied()
                .collect()
        };
        let chat_local = w
            .book
            .space(w.book.current_space())
            .is_none_or(|s| s.machine.is_none());
        let browsers = &self.browsers;
        // Clickable parts of browser panes, added after what is under them.
        let web_hits = std::cell::RefCell::new(Vec::new());
        let draw_pane = |frame: &mut Frame, renderer: &mut Renderer, id: PaneId, rect: Rect| {
            let Some(pane) = w.panes.get(&id) else {
                return;
            };
            let focused = id == w.focused;
            if let Some(page) = &pane.term.web {
                let mut p: chrome::Painter<'_, '_, Ui> = chrome::Painter {
                    clip: None,
                    r: renderer,
                    frame,
                    c: chrome::Colors::of(theme),
                    hover: Some(mouse),
                    tick,
                    hits: Vec::new(),
                    glass: false,
                };
                draw_browser(&mut p, rect, id, page, browsers.get(&id));
                web_hits.borrow_mut().append(&mut p.hits);
                return;
            }
            if let Some(chat) = &pane.term.chat {
                let mut p: chrome::Painter<'_, '_, Ui> = chrome::Painter {
                    clip: None,
                    r: renderer,
                    frame,
                    c: chrome::Colors::of(theme),
                    hover: (chat_hover == Some(id)).then_some(mouse),
                    tick,
                    hits: Vec::new(),
                    glass: false,
                };
                let mut view = pane.chat_view.borrow_mut();
                view.dock.speech.mic = mic_of(self.dictation.as_ref(), id);
                view.diagrams = cfg.chat_diagrams;
                view.zoom = cfg.view_zoom();
                view.wide = cfg.chat_width != "column";
                let active = focused && w.has_focus;
                let now = chat::host::now_ms();
                view.draw(&mut p, rect, chat, theme, active, chat_local, now);
                if view.alive {
                    spins.set(true);
                }
                if several && !focused {
                    let dim = (1.0 - cfg.unfocused_split_opacity).clamp(0.0, 1.0);
                    let Rect { x, y, w, h } = rect;
                    let alpha = (dim * 255.0) as u8;
                    frame.shade(rect, x, y, w, h, theme.background, alpha);
                }
                return;
            }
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
            if let Some((m, px)) = renderer.app_metrics(&pane.term) {
                let mut p: chrome::Painter<'_, '_, Ui> = chrome::Painter {
                    clip: None,
                    r: renderer,
                    frame,
                    c: chrome::Colors::of(theme),
                    hover: None,
                    tick,
                    hits: Vec::new(),
                    glass: false,
                };
                let found = |at: Point| {
                    let hit = search::match_at(opts.matches, at).is_some();
                    hit.then(|| opts.current_match.is_some_and(|c| c.contains(at)))
                };
                let look = appview::Opts {
                    theme,
                    focused: opts.focused,
                    cursor: !(opts.focused && opts.cursor_blink_off),
                    bold_is_bright: opts.bold_is_bright,
                    found: &found,
                };
                appview::draw(&mut p, rect, &pane.term, m, px, &look);
                if opts.opacity < 1.0 {
                    let alpha = ((1.0 - opts.opacity.clamp(0.0, 1.0)) * 255.0) as u8;
                    let Rect { x, y, w, h } = rect;
                    frame.shade(rect, x, y, w, h, theme.background, alpha);
                }
            } else {
                renderer.draw(frame, rect, &pane.term, &opts);
            }
            if let Some(copy) = &pane.copy {
                let top = pane.term.view_to_line(0);
                if let Some(row) = copy.cursor.line.checked_sub(top)
                    && row < pane.term.rows()
                {
                    renderer.draw_cell_box(frame, rect, copy.cursor.col, row, theme.cursor);
                }
                renderer.draw_overlay(frame, rect, &copy.label(), theme);
            } else if pane.search.is_some() {
                // The find bar is drawn with the interface.
            } else if focused && let Some((table, _)) = self.key_tables.last() {
                // Which key table is active, like a vim mode indicator.
                renderer.draw_overlay(frame, rect, table, theme);
            } else if head_h == 0
                && !bare
                && let Some((_, symbol, words)) = pane.badge()
            {
                renderer.draw_overlay(frame, rect, &format!("{symbol} {words}"), theme);
            }
        };
        for (id, rect) in rects
            .iter()
            .filter(|(id, _)| !floats.iter().any(|f| f.0 == *id))
        {
            draw_pane(&mut frame, &mut w.renderer, *id, *rect);
        }
        // Pane headers and alert frames sit with the terminals, so a
        // floating pane covers the tiles' headers too.
        let mut pane_hits = Vec::new();
        {
            let focused = w.focused;
            let header = |p: &mut chrome::Painter<'_, '_, Ui>, id: PaneId| {
                let px = p.px();
                if alerts.iter().any(|(a, _)| *a == id)
                    && let Some((_, r)) = alerts.iter().find(|(a, _)| *a == id)
                {
                    let alert = p.c.alert;
                    p.outline(*r, px * 2, alert);
                }
                let Some((id, r, title, folder, agent)) = heads.iter().find(|h| h.0 == id) else {
                    return;
                };
                if peek == Some(*id) {
                    let buttons = [
                        ("Keep as tab", Ui::PeekKeep),
                        ("Stop", Ui::PeekStop),
                        ("Close", Ui::PeekClose),
                    ];
                    let agent = agent.as_ref().map(|(m, t, words)| (*m, *t, words.as_str()));
                    chrome::pane_header(
                        p,
                        *r,
                        title,
                        folder,
                        agent,
                        pane_icons.get(id).copied(),
                        true,
                        &buttons,
                        Ui::Focus(*id),
                    );
                    return;
                }
                let zoom = if w.zoomed { "▣" } else { "□" };
                let float = if w.layout.is_floating(*id) {
                    "▼"
                } else {
                    "▲"
                };
                let buttons = [
                    ("…", Ui::PaneMenu(*id)),
                    (
                        "◧",
                        Ui::PaneAct(*id, Action::NewSplit(engine::layout::Direction::Right)),
                    ),
                    (
                        "⬒",
                        Ui::PaneAct(*id, Action::NewSplit(engine::layout::Direction::Down)),
                    ),
                    (float, Ui::PaneAct(*id, Action::ToggleFloatingPane)),
                    (zoom, Ui::PaneAct(*id, Action::ToggleSplitZoom)),
                    ("×", Ui::PaneAct(*id, Action::CloseSurface)),
                ];
                let agent = agent.as_ref().map(|(m, t, words)| (*m, *t, words.as_str()));
                chrome::pane_header(
                    p,
                    *r,
                    title,
                    folder,
                    agent,
                    pane_icons.get(id).copied(),
                    *id == focused && w.has_focus,
                    &buttons,
                    Ui::Focus(*id),
                );
            };
            let mut p = chrome::Painter {
                clip: None,
                r: &mut w.renderer,
                frame: &mut frame,
                c: chrome::Colors::of(theme),
                hover: Some(mouse),
                tick,
                hits: Vec::new(),
                glass: glass_on,
            };
            // Floating panes' whole frames: a tile header under one stays
            // in the terminal layer (it must be covered); the others go on
            // glass above it, like the tab row.
            let float_frames: Vec<Rect> = frames
                .iter()
                .filter(|(id, _)| floats.iter().any(|f| f.0 == *id))
                .map(|(_, r)| *r)
                .collect();
            for (id, _) in rects
                .iter()
                .filter(|(id, _)| !floats.iter().any(|f| f.0 == *id))
            {
                let covered = heads
                    .iter()
                    .find(|h| h.0 == *id)
                    .is_some_and(|h| float_frames.iter().any(|f| f.overlaps(&h.1)));
                let lift = glass_on && peek != Some(*id) && !covered;
                if lift {
                    p.frame.set_layer(1);
                }
                header(&mut p, *id);
                p.frame.set_layer(0);
            }
            pane_hits.append(&mut p.hits);
            pane_hits.append(&mut web_hits.borrow_mut());
            drop(p);
            for (id, rect) in &floats {
                // Its whole frame, header included: a soft shadow and an
                // opaque backing (the theme background itself is see-through
                // with background_opacity).
                let whole = alerts
                    .iter()
                    .chain(frames.iter())
                    .find(|(a, _)| a == id)
                    .map(|(_, r)| *r)
                    .unwrap_or(*rect);
                let px = w.renderer.scale().round().max(1.0) as usize;
                for (grow, alpha) in [(px * 6, 24u8), (px * 3, 40), (px, 70)] {
                    let sh = Rect {
                        x: whole.x.saturating_sub(grow),
                        y: whole.y.saturating_sub(grow / 2),
                        w: whole.w + grow * 2,
                        h: whole.h + grow * 2,
                    };
                    frame.shade(full, sh.x, sh.y, sh.w, sh.h, 0x000000, alpha);
                }
                frame.fill(
                    full,
                    whole.x,
                    whole.y,
                    whole.w,
                    whole.h,
                    theme.background ^ 0x010101,
                );
                draw_pane(&mut frame, &mut w.renderer, *id, *rect);
                let mut p = chrome::Painter {
                    clip: None,
                    r: &mut w.renderer,
                    frame: &mut frame,
                    c: chrome::Colors::of(theme),
                    hover: Some(mouse),
                    tick,
                    hits: Vec::new(),
                    glass: glass_on,
                };
                // The terminal takes clicks there (not a header below it).
                p.hit(*rect, Ui::Float(*id));
                header(&mut p, *id);
                let line = p.c.line;
                p.outline(whole, px, line);
                pane_hits.append(&mut p.hits);
                pane_hits.append(&mut web_hits.borrow_mut());
            }
        }
        let places = w.places;
        let mut side_scroll = w.side_scroll;
        // Something still sliding into place: draw the next frame soon.
        let mut sliding = side_moving;
        // Everything from here (the interface) is drawn above the glass.
        frame.set_layer(u8::from(glass_on));
        {
            let current = w.book.current;
            let mut p = chrome::Painter {
                clip: None,
                r: &mut w.renderer,
                frame: &mut frame,
                c: chrome::Colors::of(theme),
                hover: Some(mouse),
                tick,
                hits: Vec::new(),
                glass: glass_on,
            };
            p.hits = std::mem::take(&mut pane_hits);
            let px = p.px();
            if peek.is_some() {
                // Clicking beside the peek closes it.
                let pr = peek_rect;
                let a = pane_area;
                for r in [
                    Rect { h: pr.y - a.y, ..a },
                    Rect {
                        y: pr.y + pr.h,
                        h: (a.y + a.h).saturating_sub(pr.y + pr.h),
                        ..a
                    },
                    Rect {
                        y: pr.y,
                        w: pr.x - a.x,
                        h: pr.h,
                        ..a
                    },
                    Rect {
                        x: pr.x + pr.w,
                        y: pr.y,
                        w: (a.x + a.w).saturating_sub(pr.x + pr.w),
                        h: pr.h,
                    },
                ] {
                    p.hit(r, Ui::PeekClose);
                }
                let line = p.c.line;
                p.outline(pr, px, line);
            }
            // The blocks: docked ones first, the tab row, the panel,
            // then floating ones on top (over the panes too).
            let draw_usage = |p: &mut chrome::Painter<'_, '_, Ui>, r: Rect| {
                let names: Vec<(&str, &str)> = usage_cfg
                    .4
                    .iter()
                    .map(|id| {
                        let name = usage::AGENTS
                            .iter()
                            .find(|(i, _)| i == id)
                            .map_or(*id, |(_, n)| *n);
                        (*id, name)
                    })
                    .collect();
                let items: Vec<chrome::UsageItem> = names
                    .iter()
                    .map(|(id, name)| {
                        let u = usage_now.iter().find(|(i, _)| i == id).map(|(_, u)| u);
                        chrome::UsageItem {
                            name,
                            icon: icons::find(id),
                            five_hour: u.and_then(|u| u.five_hour).filter(|_| usage_cfg.2),
                            week: u.and_then(|u| u.week).filter(|_| usage_cfg.3),
                            spent: u.and_then(|u| u.today).map(usage::Spent::text),
                            note: match *id {
                                "claude" => "click to connect Claude Code",
                                "opencode" => "no OpenCode stats yet",
                                "agy" => "no agy usage yet",
                                _ => "no data yet",
                            },
                        }
                    })
                    .collect();
                chrome::usage_bar(
                    p,
                    r,
                    &items,
                    usage_cfg.0,
                    usage_cfg.1,
                    usage::now(),
                    Ui::Grip(dock::Block::Usage),
                    // Each agent can be dragged along the bar (its click is
                    // the bar's menu, or connecting Claude Code).
                    &|i| names.get(i).map(|(id, _)| Ui::UsageItem(id)),
                );
            };
            let mut draw_side = |p: &mut chrome::Painter<'_, '_, Ui>, side: Rect| {
                let footer = [
                    ("Go To", Ui::Act(Action::GotoPicker)),
                    ("Settings", Ui::Act(Action::Settings(String::new()))),
                ];
                chrome::sidebar(
                    p,
                    side,
                    &side_rows,
                    &footer,
                    &|c| Ui::Side(c.clone()),
                    Ui::Grip(dock::Block::Sidebar),
                    &mut side_scroll,
                )
                .into_iter()
                .filter_map(|(i, r)| {
                    let row = side_rows.get(i)?;
                    if r.h > 0
                        && row.kind == sidebar::Kind::Agent
                        && row.tone == sidebar::Tone::Working
                    {
                        spins.set(true);
                    }
                    Some((r, row.drag.clone()?))
                })
                .collect::<Vec<_>>()
            };
            let draw_panel = |p: &mut chrome::Painter<'_, '_, Ui>,
                              kind: panels::Kind,
                              rect: Rect| {
                // The fields themselves: the closure must not borrow
                // all of `w` (the renderer is borrowed mutably).
                let view = match kind {
                    panels::Kind::Files => w.files.as_ref(),
                    panels::Kind::Changes => w.changes.as_ref(),
                };
                let Some(view) = view else { return };
                let pal = &theme.palette;
                let c_tint = p.c.tint;
                let rows: Vec<chrome::ListRow> = view
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| chrome::ListRow {
                        word: repo_words
                            .get(&r.path)
                            .filter(|_| r.dir && kind == panels::Kind::Changes)
                            .map(|(word, tone)| (word.as_str(), pull_color(*tone, pal, p.c.dim))),
                        mark: &r.mark,
                        mark_color: match r.mark.trim_end_matches(['✓', '±']) {
                            "M" | "R" => pal[11],
                            "A" | "??" => pal[10],
                            "D" | "U" => pal[9],
                            _ => theme.foreground,
                        },
                        icon: Some(if r.dir {
                            if r.mark == "▾" {
                                "folder.fill"
                            } else {
                                "folder"
                            }
                        } else {
                            file_symbol(&r.text)
                        }),
                        icon_color: if r.dir || (kind == panels::Kind::Files && view.selected == i)
                        {
                            c_tint
                        } else {
                            theme.foreground
                        },
                        text: &r.text,
                        depth: r.depth,
                        bold: r.dir,
                    })
                    .collect();
                let symbol = match kind {
                    panels::Kind::Files => chrome::FILES_SYMBOL,
                    panels::Kind::Changes => chrome::CHANGES_SYMBOL,
                };
                let title = match kind {
                    panels::Kind::Changes => format!("CHANGES  {}", view.files()),
                    panels::Kind::Files => "FILES".to_string(),
                };
                let rect = if kind == panels::Kind::Files {
                    let path = view
                        .root
                        .as_ref()
                        .map(|r| r.display().to_string())
                        .unwrap_or_default();
                    chrome::files_toolbar(p, rect, &path, &|action| match action {
                        chrome::FilesAction::FindProject => Ui::Act(Action::ProjectSearch(false)),
                        _ => Ui::Files(action),
                    })
                } else if view.root.is_some() {
                    chrome::changes_toolbar(
                        p,
                        rect,
                        [
                            Ui::Act(Action::ReviewChanges(String::new())),
                            Ui::Act(Action::GitCommit),
                            Ui::Act(Action::DraftCommit),
                            Ui::Act(Action::GitSync(gitreview::Sync::Pull)),
                            Ui::Act(Action::GitSync(gitreview::Sync::Push)),
                        ],
                    )
                } else {
                    rect
                };
                let row = match &pull_request {
                    pr::brief::Found::Pr(b) if kind == panels::Kind::Changes => Some((
                        format!("{}  {}", b.name(), b.title),
                        b.word.as_str(),
                        pull_color(b.tone, pal, p.c.dim),
                    )),
                    pr::brief::Found::CanOpen if kind == panels::Kind::Changes => {
                        Some(("Create Pull Request…".into(), "", p.c.dim))
                    }
                    pr::brief::Found::CanOpenMerge if kind == panels::Kind::Changes => {
                        Some(("Create Merge Request…".into(), "", p.c.dim))
                    }
                    _ => None,
                };
                let rect = match row.filter(|_| view.root.is_some()) {
                    Some((text, word, color)) => {
                        let open = Ui::Act(Action::PullRequest(String::new()));
                        let symbol = chrome::PULL_SYMBOL;
                        chrome::panel_row(p, rect, symbol, &text, word, color, Some(open))
                    }
                    None => rect,
                };
                let stopped = view.stopped.as_ref().filter(|_| view.root.is_some());
                let rect = match stopped.filter(|_| kind == panels::Kind::Changes) {
                    Some(s) => {
                        let color = if s.left > 0 { pal[9] } else { pal[10] };
                        let open = Ui::Act(Action::ReviewConflicts);
                        let symbol = chrome::CONFLICT_SYMBOL;
                        let (title, word) = (s.title(), s.word());
                        chrome::panel_row(p, rect, symbol, &title, &word, color, Some(open))
                    }
                    None => rect,
                };
                let only = view.only.as_ref().filter(|_| view.root.is_some());
                let rect = match only.filter(|_| kind == panels::Kind::Files) {
                    Some(only) => {
                        let text = match only.is_empty() {
                            true => "Not everything is checked out".into(),
                            false => format!("Only {}", only.join(", ")),
                        };
                        let (symbol, color) = (chrome::ONLY_SYMBOL, p.c.dim);
                        chrome::panel_row(p, rect, symbol, &text, "", color, None)
                    }
                    None => rect,
                };
                chrome::side_list(
                    p,
                    rect,
                    &title,
                    &view.note,
                    symbol,
                    &rows,
                    view.scroll,
                    &|i| Ui::PanelRow(kind, i),
                    (kind == panels::Kind::Changes && view.root.is_some()).then_some(Ui::GitMenu),
                    Ui::Act(Action::TogglePanel(panels_kind_name(kind))),
                    Ui::Grip(panel_block(kind)),
                );
            };
            let floating = |b: dock::Block| matches!(places[b.index()], dock::Place::Float(_));
            if let Some(r) = usage_rect.filter(|_| !floating(dock::Block::Usage)) {
                draw_usage(&mut p, r);
            }
            let mut side_drags = Vec::new();
            if let Some(side) = side_rect.filter(|_| !floating(dock::Block::Sidebar)) {
                side_drags = draw_side(&mut p, side);
            }
            if let Some(bar) = bar_rect {
                // Chips slide to a new place (a drag, Move Tab): each
                // starts where it was drawn and eases in.
                let xs = chrome::tab_xs(bar, bar_tabs.len(), &bar_right, p.cw());
                let mut drawn = HashMap::new();
                let shifts: Vec<isize> = bar_tabs
                    .iter()
                    .zip(&xs)
                    .map(|((t, ..), base)| {
                        let base = *base as f32;
                        let off = match w.tab_x.get(t) {
                            Some(was) if !calm => (was - base) * 0.72,
                            _ => 0.0,
                        };
                        let off = if off.abs() < 0.5 { 0.0 } else { off };
                        sliding |= off != 0.0;
                        drawn.insert(*t, base + off);
                        off.round() as isize
                    })
                    .collect();
                w.tab_x = drawn;
                let lifted = match &self.ui_drag {
                    Some(UiDrag {
                        grab: Grab::Tab(t),
                        moving: true,
                        ..
                    }) => Some(*t),
                    _ => None,
                };
                let chips: Vec<chrome::TabChip> = bar_tabs
                    .iter()
                    .zip(shifts)
                    .map(|((t, title, mark, icon, symbol), shift)| chrome::TabChip {
                        title,
                        current: *t == current,
                        agent: mark.map(|m| (m, sidebar::mark_tone(m))),
                        icon: *icon,
                        symbol: *symbol,
                        shift,
                        lifted: lifted == Some(*t),
                    })
                    .collect();
                let ids: Vec<workspace::TabId> = bar_tabs.iter().map(|t| t.0).collect();
                chrome::tab_bar(
                    &mut p,
                    bar,
                    &chips,
                    &bar_right,
                    &|i, close| {
                        Ui::Tab(if close {
                            TabHit::Close(ids[i])
                        } else {
                            TabHit::Show(ids[i])
                        })
                    },
                    Ui::Tab(TabHit::New),
                    Ui::None,
                    // Terminal Mode has no Files/Changes to open.
                    &[
                        ("+", false, Ui::NewMenu),
                        (
                            "Files",
                            panel_open(panels::Kind::Files),
                            Ui::Act(Action::TogglePanel(panels_kind_name(panels::Kind::Files))),
                        ),
                        (
                            "Changes",
                            panel_open(panels::Kind::Changes),
                            Ui::Act(Action::TogglePanel(panels_kind_name(panels::Kind::Changes))),
                        ),
                    ][..if w.bare { 1 } else { 3 }],
                    status_items
                        .contains(&tabstatus::Item::Resources)
                        .then_some(Ui::Act(Action::Resources(false))),
                );
            }
            for kind in PANEL_KINDS {
                if let Some(rect) = panel_rect(kind).filter(|_| !floating(panel_block(kind))) {
                    draw_panel(&mut p, kind, rect);
                }
            }
            if w.empty {
                chrome::empty_screen(
                    &mut p,
                    pane_area,
                    "No terminals open",
                    chrome::OPEN_HERE,
                    &[("New Terminal", Ui::Act(Action::NewTab))],
                );
            } else if ghost_shown && asleep {
                chrome::empty_screen(
                    &mut p,
                    pane_area,
                    "This space is asleep",
                    "Its tabs open again, agents go on with their conversations.",
                    &[
                        ("Wake Up", Ui::Act(Action::ToggleSpaceSleep)),
                        ("Close Space", Ui::Act(Action::CloseSpace)),
                    ],
                );
            } else if ghost_shown {
                // A space with no terminals stays (a project folder).
                chrome::empty_screen(
                    &mut p,
                    pane_area,
                    "No terminals in this space",
                    chrome::OPEN_HERE,
                    &[
                        ("New Terminal", Ui::Act(Action::NewTab)),
                        ("Start Agent", Ui::NewMenu),
                        ("Close Space", Ui::Act(Action::CloseSpace)),
                    ],
                );
            }
            for b in dock::Block::ALL.into_iter().filter(|b| floating(*b)) {
                let r = match b {
                    dock::Block::Usage => usage_rect,
                    dock::Block::Sidebar => side_rect,
                    dock::Block::Files => panel_rect(panels::Kind::Files),
                    dock::Block::Changes => panel_rect(panels::Kind::Changes),
                };
                let Some(r) = r else { continue };
                let rad = p.radius() * 3;
                // On glass it floats above the bars (their content would
                // show through otherwise), like a menu, over a backing in
                // the terminal layer so the panes' text under it doesn't
                // show through the glass.
                if p.glass {
                    p.frame.set_layer(0);
                    // One step off the theme background: that exact color
                    // gets background_opacity, the backing must be solid.
                    let bg = p.c.bg ^ 1;
                    p.round(r, rad, bg);
                    p.frame.set_layer(2);
                }
                // Over the panes: a shadow, and the panes don't get clicks
                // through it.
                p.shadow(r, rad);
                p.hit(r, Ui::Grip(b));
                match b {
                    dock::Block::Usage => draw_usage(&mut p, r),
                    dock::Block::Sidebar => side_drags = draw_side(&mut p, r),
                    dock::Block::Files => draw_panel(&mut p, panels::Kind::Files, r),
                    dock::Block::Changes => draw_panel(&mut p, panels::Kind::Changes, r),
                }
                if !p.glass {
                    let line = p.c.line;
                    let px = p.px();
                    p.outline(r, px, line);
                }
                let s = p.px() * 10;
                p.hit(
                    Rect {
                        x: (r.x + r.w).saturating_sub(s),
                        y: (r.y + r.h).saturating_sub(s),
                        w: s,
                        h: s,
                    },
                    Ui::GripCorner(b),
                );
            }
            w.side_scroll = side_scroll;
            w.side_drags = side_drags
                .into_iter()
                .map(|(r, d)| {
                    let name = side_rows
                        .iter()
                        .find(|row| row.drag.as_ref() == Some(&d))
                        .map(|row| row.text.clone())
                        .unwrap_or_default();
                    (r, d, name)
                })
                .collect();
            // A drag: where it lands (gliding from where it showed
            // last), then the lifted copy at the mouse.
            let shown_zone = match &drop_now {
                Some(d) if !matches!(d.target, Target::NewWindow | Target::Window(_)) => {
                    let to = d.zone;
                    let z = match w.zone_shown {
                        Some(was) if !calm => {
                            let mix = |a: usize, b: usize| {
                                let v = a as f32 + (b as f32 - a as f32) * 0.45;
                                if (v - b as f32).abs() < 1.0 {
                                    b
                                } else {
                                    v.round() as usize
                                }
                            };
                            Rect {
                                x: mix(was.x, to.x),
                                y: mix(was.y, to.y),
                                w: mix(was.w, to.w),
                                h: mix(was.h, to.h),
                            }
                        }
                        _ => to,
                    };
                    sliding |= z != to;
                    Some(z)
                }
                _ => None,
            };
            w.zone_shown = shown_zone;
            if let (Some(d), Some(zone)) = (&drop_now, shown_zone) {
                let tint = p.c.tint;
                let rad = p.radius() * 2;
                if d.line {
                    p.round(zone, zone.h / 2, tint);
                } else {
                    // A tinted rounded wash with a brighter rim.
                    let rim = Rect {
                        x: zone.x + px * 3,
                        y: zone.y + px * 3,
                        w: zone.w.saturating_sub(px * 6),
                        h: zone.h.saturating_sub(px * 6),
                    };
                    p.round_alpha(zone, rad + px * 3, tint, 40);
                    p.round_alpha(rim, rad, tint, 46);
                }
            }
            if let Some((r, name)) = &ghost_now {
                let rad = p.radius() * 2;
                p.shadow(*r, rad);
                let (bg, line, fg) = (p.c.chrome, p.c.tint, p.c.fg);
                // Lifted: a rounded card with a thin accent edge, a little
                // see-through.
                p.round_alpha(*r, rad, line, 200);
                let inner = Rect {
                    x: r.x + px,
                    y: r.y + px,
                    w: r.w.saturating_sub(px * 2),
                    h: r.h.saturating_sub(px * 2),
                };
                p.round_alpha(inner, rad.saturating_sub(px), bg, 235);
                let label = match &drop_now {
                    Some(d) if d.target == Target::NewWindow => "New Window",
                    Some(DropHint {
                        target: Target::Window(_),
                        ..
                    }) => "Move to Window",
                    Some(DropHint {
                        target: Target::Float(_),
                        ..
                    }) => "Float Here",
                    _ => name.as_str(),
                };
                let lw = p.label_w(label, chrome::Style::Emphasis).min(r.w);
                p.label(
                    r.x + r.w.saturating_sub(lw) / 2,
                    r.y,
                    r.h.min(p.ch() * 2),
                    label,
                    fg,
                    chrome::Style::Emphasis,
                    r.w,
                );
            }
            // Find bars over the panes that search (Cmd+F).
            for (id, rect) in rects.iter() {
                let Some(s) = w.panes.get(id).and_then(|p| p.search.as_ref()) else {
                    continue;
                };
                let chat = w.panes.get(id).filter(|p| p.term.chat.is_some());
                let (pos, total) = match chat {
                    Some(p) => p.chat_view.borrow().found(),
                    None => s.position(),
                };
                let view = chrome::FindView {
                    query: &s.query,
                    cursor: s.cursor,
                    pos,
                    total,
                    focused: *id == w.focused && w.has_focus,
                };
                let l = w
                    .appear
                    .look(&format!("find{id}"), now, (0, -pt(8.0)), calm);
                p.frame.set_motion(l.fade, l.shift);
                let mark = p.frame.mark();
                let id = *id;
                chrome::find_bar(&mut p, *rect, &view, &|h| Ui::Find(id, h));
                if let Some(m) = mark {
                    w.appear
                        .keep(&format!("find{id}"), p.frame.drawn_since(m), (0, -pt(8.0)));
                }
                p.frame.set_motion(255, (0, 0));
            }
            dictation_bar(self.dictation.as_ref(), &mut p, wid, &rects);
            if w.has_focus && !toast_list.is_empty() {
                let views: Vec<chrome::Toast> = toast_list
                    .iter()
                    .map(
                        |(_, title, body, tone, icon, allow, button)| chrome::Toast {
                            title,
                            body,
                            tone: *tone,
                            icon: *icon,
                            allow: *allow,
                            button: *button,
                        },
                    )
                    .collect();
                let ids: Vec<u64> = toast_list.iter().map(|t| t.0).collect();
                // Each slides in from the right as it comes.
                let looks: Vec<motion::Look> = ids
                    .iter()
                    .map(|id| {
                        w.appear
                            .look(&format!("toast{id}"), now, (pt(48.0), 0), calm)
                    })
                    .collect();
                chrome::toasts(&mut p, pane_area, &views, &looks, &|i, part| {
                    Ui::Toast(ids[i], part)
                });
            }
            if let Some(form) = &w.space_form {
                let whole = Rect {
                    x: 0,
                    y: 0,
                    w: width,
                    h: height,
                };
                // Rises a little, like a sheet.
                let l = w.appear.look("form", now, (0, pt(16.0)), calm);
                p.frame.set_motion(l.fade, l.shift);
                let mark = p.frame.mark();
                chrome::space_form(&mut p, whole, form, &Ui::Form, Ui::FormClose, Ui::None);
                if let Some(m) = mark {
                    w.appear.keep("form", p.frame.drawn_since(m), (0, pt(16.0)));
                }
                p.frame.set_motion(255, (0, 0));
            }
            if let Some(form) = &w.cmd_form {
                let whole = Rect {
                    x: 0,
                    y: 0,
                    w: width,
                    h: height,
                };
                let l = w.appear.look("cmdform", now, (0, pt(16.0)), calm);
                p.frame.set_motion(l.fade, l.shift);
                let mark = p.frame.mark();
                let problem = form.problem(&quickcmd::load());
                chrome::command_form(
                    &mut p,
                    whole,
                    form,
                    problem.as_deref(),
                    &Ui::CmdForm,
                    Ui::CmdFormClose,
                    Ui::None,
                );
                if let Some(m) = mark {
                    w.appear
                        .keep("cmdform", p.frame.drawn_since(m), (0, pt(16.0)));
                }
                p.frame.set_motion(255, (0, 0));
            }
            if let Some(n) = &w.notice {
                let whole = Rect {
                    x: 0,
                    y: 0,
                    w: width,
                    h: height,
                };
                let l = w.appear.look("notice", now, (0, pt(16.0)), calm);
                p.frame.set_motion(l.fade, l.shift);
                let mark = p.frame.mark();
                chrome::notice(&mut p, whole, n, &Ui::Notice, Ui::NoticeClose, Ui::None);
                if let Some(m) = mark {
                    w.appear
                        .keep("notice", p.frame.drawn_since(m), (0, pt(16.0)));
                }
                p.frame.set_motion(255, (0, 0));
            }
            if let Some(pop) = &w.popup {
                let whole = Rect {
                    x: 0,
                    y: 0,
                    w: width,
                    h: height,
                };
                // Drops down from its button.
                let l = w.appear.look("popup", now, (0, -pt(8.0)), calm);
                p.frame.set_motion(l.fade, l.shift);
                let mark = p.frame.mark();
                chrome::popup(
                    &mut p,
                    whole,
                    &pop.entries,
                    pop.anchor,
                    pop.from_left,
                    pop.selected,
                    &Ui::PopupRow,
                    &Ui::PopupRemove,
                    &Ui::PopupEdit,
                    Ui::PopupClose,
                    Ui::None,
                );
                if let Some(m) = mark {
                    w.appear
                        .keep("popup", p.frame.drawn_since(m), (0, -pt(8.0)));
                }
                p.frame.set_motion(255, (0, 0));
            }
            w.hits = p.hits;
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
        if let Some(pal) = &w.palette {
            let row = |title, detail, icon| chrome::PaletteRow {
                title,
                detail,
                icon,
                ..Default::default()
            };
            let rows: Vec<chrome::PaletteRow> = if let Some(places) = &pal.places {
                let grouped = pal.pool.is_some();
                pal.place_hits()
                    .iter()
                    .map(|&i| chrome::PaletteRow {
                        head: pal.heads.get(i).cloned().flatten(),
                        symbol: places[i].symbol().filter(|_| grouped),
                        ..row(
                            places[i].title.clone(),
                            places[i].detail.clone(),
                            places[i].icon,
                        )
                    })
                    .collect()
            } else if let Some(keys) = &pal.keys {
                pal.key_hits()
                    .iter()
                    .map(|&i| {
                        row(
                            keys[i].1.clone(),
                            menu::trigger_text_label(&keys[i].0),
                            None,
                        )
                    })
                    .collect()
            } else if pal.ask.is_some() {
                Vec::new()
            } else {
                palette::filter(&self.palette_entries, &pal.query)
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
                        let icon = match action {
                            Action::StartAgent(cmd)
                            | Action::AgentTerminal(cmd)
                            | Action::StartChat(cmd) => icons::find(cmd),
                            _ => None,
                        };
                        row(title.to_string(), keys, icon)
                    })
                    .collect()
            };
            let label = pal
                .ask
                .as_ref()
                .map(|a| format!("{}   Enter · Esc", a.label));
            let mut p = chrome::Painter {
                clip: None,
                r: &mut w.renderer,
                frame: &mut frame,
                c: chrome::Colors::of(theme),
                hover: Some(mouse),
                tick,
                hits: std::mem::take(&mut w.hits),
                glass: glass_on,
            };
            // Comes down a little into place, like Spotlight.
            let l = w.appear.look("palette", now, (0, -pt(12.0)), calm);
            p.frame.set_motion(l.fade, l.shift);
            let mark = p.frame.mark();
            chrome::palette(
                &mut p,
                full,
                &pal.query,
                pal.cursor,
                label.as_deref().or(pal.caption.as_deref()),
                &rows,
                pal.selected,
                if pal.places.is_some() {
                    match pal.list {
                        palette::List::Places => chrome::PaletteMode::Places,
                        palette::List::Sessions => chrome::PaletteMode::Sessions,
                        palette::List::Sources => chrome::PaletteMode::Sources,
                        palette::List::Anything => chrome::PaletteMode::Anything,
                    }
                } else if pal.keys.is_some() {
                    chrome::PaletteMode::Keys
                } else if pal.ask.is_some() {
                    chrome::PaletteMode::Ask
                } else {
                    chrome::PaletteMode::Commands
                },
                &Ui::PaletteRow,
                Ui::PaletteClose,
                Ui::None,
            );
            if let Some(m) = mark {
                w.appear
                    .keep("palette", p.frame.drawn_since(m), (0, -pt(12.0)));
            }
            p.frame.set_motion(255, (0, 0));
            w.hits = p.hits;
        }
        if let (Some((section, selected)), Some((titles, rows))) = (w.settings, &settings_view) {
            let views: Vec<chrome::SettingRow> = rows
                .iter()
                .map(|(title, help, value, kind)| chrome::SettingRow {
                    title,
                    help,
                    value,
                    kind,
                })
                .collect();
            let mut p = chrome::Painter {
                clip: None,
                r: &mut w.renderer,
                frame: &mut frame,
                c: chrome::Colors::of(theme),
                hover: Some(mouse),
                tick,
                hits: std::mem::take(&mut w.hits),
                glass: glass_on,
            };
            let agents = titles.get(section).is_some_and(|t| *t == settings::AGENTS);
            let file = match agents {
                true => ("Open Agents File", Ui::Act(Action::OpenAgents)),
                false => ("Open Config File", Ui::Act(Action::OpenConfig)),
            };
            let mut footer = vec![
                ("Reset to Defaults…", Ui::Act(Action::ResetSettings)),
                file,
                ("Done", Ui::SettingsClose),
            ];
            if titles
                .get(section)
                .is_some_and(|t| *t == settings::WORKTREES)
            {
                let clean = Ui::Act(Action::CleanWorktrees);
                footer.insert(2, ("Clean Up Worktrees…", clean));
            }
            if agents {
                let more = Ui::Act(Action::Extensions(Default::default()));
                footer.insert(2, ("MCP, Skills, Plugins…", more));
            }
            let keys_file = Ui::Set(chrome::SetHit::Keys(shortcuts::view::Hit::OpenFile));
            let keys_footer = [
                ("Open Keybinds File", keys_file),
                ("Done", Ui::SettingsClose),
            ];
            let l = w.appear.look("settings", now, (0, pt(16.0)), calm);
            p.frame.set_motion(l.fade, l.shift);
            let mark = p.frame.mark();
            let current = &self.theme_name;
            let cards: Vec<chrome::ThemeCard> = if gallery {
                self.theme_cards
                    .iter()
                    .map(|(name, theme)| chrome::ThemeCard {
                        name,
                        theme,
                        current: name == current,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let commands = &settings_commands;
            let command_cards: Vec<chrome::CommandCard> = commands
                .iter()
                .map(|c| chrome::CommandCard {
                    name: &c.name,
                    command: &c.command,
                    keys: if c.key.is_empty() {
                        String::new()
                    } else {
                        quickcmd::key_label(&c.key)
                    },
                    place: c.open.label(),
                })
                .collect();
            let keys = self.shortcuts.as_ref().filter(|_| show_keys);
            let shown = keys.map_or(Vec::new(), |k| w.shortcuts.shown(&k.rows));
            let lines = keys.map_or(Vec::new(), |k| shortcuts::lines(&k.rows, &shown));
            let list = keys.map(|k| shortcuts::view::List {
                page: &w.shortcuts,
                rows: &k.rows,
                shown: &shown,
                lines: &lines,
                problem: k.problem.as_deref(),
            });
            let body = match &list {
                Some(list) => chrome::SetBody::Keys(list),
                None if show_commands => chrome::SetBody::Commands(&command_cards),
                None if gallery => chrome::SetBody::Themes(&cards),
                None => chrome::SetBody::Rows(&views),
            };
            let room = chrome::settings(
                &mut p,
                full,
                titles,
                section,
                &body,
                selected,
                &mut w.settings_top,
                &Ui::Set,
                if show_keys { &keys_footer } else { &footer },
                Ui::SettingsClose,
                Ui::None,
            );
            if show_keys {
                w.shortcuts.room = room;
            }
            w.settings_fit = room;
            if let Some(m) = mark {
                w.appear
                    .keep("settings", p.frame.drawn_since(m), (0, pt(16.0)));
            }
            p.frame.set_motion(255, (0, 0));
            w.hits = p.hits;
        }
        // Closed panels (menus, palette, settings, sheets, find bars) fade
        // out over everything, taking no clicks.
        for (drawn, l) in w.appear.leaving(now, calm) {
            frame.replay(drawn, l.fade, l.shift);
        }
        if let Some(tip) = &tip {
            let mut p = chrome::Painter {
                clip: None,
                r: &mut w.renderer,
                frame: &mut frame,
                c: chrome::Colors::of(theme),
                hover: Some(mouse),
                tick,
                hits: Vec::new(),
                glass: glass_on,
            };
            draw_tip(&mut p, &w.hits, tip);
        }
        let opacity = if self.opaque_override {
            1.0
        } else {
            cfg.background_opacity
        };
        // The sidebar and tab row are see-through like the terminal.
        let chrome_bg = chrome::Colors::of(theme).chrome;
        // `frame` (which borrows `scene` or the pixels) ends here.
        let t_render = Instant::now();
        let backgrounds = [theme.background, chrome_bg];
        match &w.presenter {
            #[cfg(target_os = "macos")]
            Presenter::Gpu(surface) => {
                if let Some(g) = &self.gpu {
                    let sync = w
                        .resized_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(500));
                    g.render(surface, &scene, &backgrounds, opacity, sync);
                }
            }
            #[cfg(target_os = "macos")]
            Presenter::Cpu(p) => p.present(&w.pixels, width, height, &backgrounds, opacity),
            // The render thread takes the scene; the next frame starts a
            // new one.
            Presenter::Wgpu(surface) => {
                surface.render(std::mem::take(&mut scene), &backgrounds, opacity)
            }
        }
        #[cfg(target_os = "macos")]
        if matches!(w.presenter, Presenter::Gpu(_)) {
            let panels = if glass_on {
                scene.glass.clone()
            } else {
                Vec::new()
            };
            if let Ok(h) = winit::raw_window_handle::HasWindowHandle::window_handle(&*w.window)
                && let winit::raw_window_handle::RawWindowHandle::AppKit(a) = h.as_raw()
            {
                // SAFETY: winit's live NSView for this window; main thread.
                let view: &objc2::runtime::AnyObject = unsafe { a.ns_view.cast().as_ref() };
                w.glass
                    .sync(view, &panels, w.window.scale_factor(), chrome_bg);
                // background_blur 20 (Ghostty's `true`) and up is the
                // glass's full blur; less fades it toward none.
                let blur = if glass_on && opacity < 1.0 {
                    f64::from(cfg.background_blur.min(20)) / 20.0
                } else {
                    0.0
                };
                w.glass.set_backdrop(view, blur);
            }
        }
        w.spins = spins.get();
        w.scene = scene;
        // A panel still coming in: draw again in a display frame (120 Hz;
        // asking right away would draw faster than the screen shows).
        w.appear_next =
            (w.appear.end_frame(now) || sliding).then(|| now + Duration::from_millis(8));
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            static FIRST: AtomicBool = AtomicBool::new(true);
            if FIRST.swap(false, Ordering::Relaxed) {
                startup_mark("first frame drawn");
            }
        }
        // What the window shows, for looking at the interface in tests.
        if !gpu
            && let Some(path) = frame_file()
            && let Err(e) = save_frame(std::path::Path::new(&path), &w.pixels, width, height)
        {
            eprintln!("ring: RING_FRAME_PNG: {e}");
        }
        if std::env::var_os("RING_FRAME_TIMES").is_some() {
            let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "ring: frame {:.2} ms (present {:.2} ms, {})",
                ms(started),
                ms(t_render),
                if matches!(w.presenter, Presenter::Wgpu(_)) {
                    "wgpu, handed to the render thread"
                } else if gpu {
                    "metal"
                } else {
                    "cpu"
                }
            );
        }
    }

    /// The focused window, if its focused pane has a blinking cursor.
    fn blinking_window(&self) -> Option<WindowId> {
        let id = self.key_win?;
        let w = self.wins.get(&id)?;
        let p = w.panes.get(&w.focused)?;
        // Blinks off in Settings wins over a program (or the shell's
        // prompt cursor) asking for a blinking one.
        let blink = self.user.config.cursor_blink && p.term.cursor_blink.unwrap_or(true);
        (w.has_focus
            && !w.occluded
            && !w.retired
            && w.closed_until.is_none()
            && blink
            && p.term.cursor_on_screen().is_some())
        .then_some(id)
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
        // Closed (a pane, or a pane of a closed tab) but kept for Undo:
        // keep its screen up to date, so Undo brings back what it printed.
        let stashed = self.stash.get_mut(&id).map(|st| &mut st.pane).or_else(|| {
            self.tab_stash
                .values_mut()
                .flat_map(|t| t.panes.iter_mut())
                .find(|(pid, _)| *pid == id)
                .map(|(_, p)| p)
        });
        if let Some(p) = stashed {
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
        let was = w.renderer.cell_of(&p.term);
        p.parser.advance(&mut p.term, bytes);
        // One of Ringmaster's screens came or went: its cells have another
        // size.
        if w.renderer.cell_of(&p.term) != was {
            w.relayout();
        }
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        self.glance.printed(Instant::now());
        // OSC 133 says this is a shell prompt, not an agent dialog.
        // Don't inspect the foreground process on each output chunk; the
        // delayed check does that once per burst when a program is running.
        // A chat reports what it asks itself.
        if p.term.chat.is_none()
            && dialog_check_needed(&p.term, p.status.is_some() || p.asked_on_screen.is_some())
        {
            self.dialog_due
                .entry(id)
                .or_insert_with(|| Instant::now() + DIALOG_CHECK);
        }
        if !p.term.responses.is_empty() {
            let replies = std::mem::take(&mut p.term.responses);
            if p.pty.answers_queries() {
                p.pty.write(&replies);
            }
        }
        if startup_marks_on() {
            thread_local! {
                static SEEN: std::cell::RefCell<std::collections::HashSet<(PaneId, bool)>> = Default::default();
            }
            let prompt = !p.term.prompt_lines().is_empty();
            for (stage, now) in [(false, true), (true, prompt)] {
                if now && SEEN.with(|s| s.borrow_mut().insert((id, stage))) {
                    startup_mark(&format!(
                        "pane {id:?}: {}",
                        if stage {
                            "first prompt"
                        } else {
                            "first output"
                        }
                    ));
                }
            }
        }
        if self.pending_type.contains_key(&id) {
            self.flush_typed(Instant::now());
        }
        if let Some(d) = self.drafts.get_mut(&id) {
            d.look = Some(Instant::now() + DRAFT_QUIET);
        }
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        if let Some(search) = &mut p.search {
            search.dirty = true;
        }
        let requests = std::mem::take(&mut p.term.requests);
        let focused_output = id == w.focused && w.has_focus;
        let title_changed = p.term.title_changed;
        if p.term.title_changed {
            p.term.title_changed = false;
            if id == w.focused {
                w.update_title();
            }
        }
        // winit merges many redraw requests into one frame. Output of a
        // pane no one sees (another tab) draws nothing; a new title does
        // (the sidebar and tab row show it).
        let shown = w.peek == Some(id) || w.rects().iter().any(|(r, _)| *r == id);
        let typing = focused_output
            && self
                .key_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(150));
        if title_changed || !requests.is_empty() || typing {
            w.window.request_redraw();
        } else if shown && w.output_next.is_none() {
            // Programs write a screen in many small pieces (an agent's
            // spinner: dozens a second). Gather them a moment and draw at
            // most OUTPUT_FPS frames a second instead of one per piece.
            let now = Instant::now();
            let next = w
                .drawn_at
                .map_or(now, |t| t + OUTPUT_FRAME)
                .max(now + OUTPUT_GATHER);
            w.output_next = Some(next);
        }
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
        let Some(w) = win!(self) else { return };
        let looking = w.has_focus && w.focused == id;
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        let before = p.status.as_ref().map(|s| s.shown().to_string());
        let after = report.shown().to_string();
        // The agent's own report replaces one made from its screen.
        p.asked_on_screen = None;
        let report = report.keep_session(p.status.as_ref());
        p.status = (after != "clear").then_some(report);
        p.status_seen = looking;
        let became = |s: &str| after == s && before.as_deref() != Some(s);
        let busy = |s: &str| matches!(s, "working" | "blocked");
        let turn_over = before.as_deref().is_some_and(busy) && !busy(&after);
        let became_busy = became("working");
        // Tell the user when an agent needs them or finished, unless they
        // are looking at it.
        let news = !looking
            && ["blocked", "done", "error", "paused"]
                .into_iter()
                .any(became);
        let app = p.status.as_ref().map(|s| s.app.clone()).unwrap_or_default();
        let msg = p.status.as_ref().map(|s| s.msg.clone()).unwrap_or_default();
        // It stopped at its plan's usage limit, and says until when.
        let kind = p.status.as_ref().and_then(|s| s.kind.as_deref());
        let at_limit = kind == Some("limit");
        // A permission dialog: the toast and the notification get Allow.
        let asks = after == "blocked" && p.asks_permission();
        let fallback = p.term.title.clone();

        let wid = w.window.id();
        let space = w
            .tab_of_pane(id)
            .and_then(|t| w.book.tab(t).map(|t| t.space));
        let place = space.map(|s| w.space_label(s)).unwrap_or_default();
        let muted = space.and_then(|s| w.book.space(s)).is_some_and(|s| s.muted);
        w.update_title();
        w.window.request_redraw();
        if let Some(report) = w.panes.get(&id).and_then(|p| p.status.as_ref()) {
            self.activity
                .record(id, before.as_deref(), report, &place, looking);
        }
        // Answered (in the terminal or by a button): its notification goes,
        // or the toast in its place.
        if before.as_deref() == Some("blocked") && after != "blocked" {
            os::withdraw(&id.to_string());
            let asks = |t: &Toast| t.target == Some((wid, id)) && t.tone == sidebar::Tone::Alert;
            self.toasts.retain(|t| !asks(t));
            self.redraw_all();
        }
        if turn_over {
            self.watch_pulls(id);
        }
        if turn_over || became_busy {
            self.name_branch(id);
        }
        if !news {
            return;
        }
        let cfg = &self.user.config;
        // Muted space, or a kind of news turned off: no sound, notification
        // or toast (the activity list above still has it).
        // A failure needs the person as much as a question does.
        let wanted = if after == "blocked" || after == "error" {
            cfg.notify_needs_you
        } else {
            cfg.notify_finished
        };
        if muted || !wanted {
            return;
        }
        sound::play(if after == "done" || after == "paused" {
            &cfg.sound_done
        } else {
            &cfg.sound_blocked
        });
        // A notification like any app's: the agent, the project, what it
        // asks, its logo; Allow / Deny for a permission. Shown with
        // Ringmaster in front too. The window's toast only when the system
        // won't show it (no app bundle, notifications turned off).
        let in_front = self.wins.values().any(|w| w.has_focus);
        let picture = self
            .wins
            .values()
            .find_map(|w| w.panes.get(&id))
            .and_then(|p| pane_icon(p, &self.core_infos))
            .and_then(icons::notice_png);
        let name = agents::display_name(if app.is_empty() { "agent" } else { &app });
        let body = match (after.as_str(), msg.is_empty()) {
            ("done", true) => "Finished".to_string(),
            ("done", false) => format!("Finished: {msg}"),
            _ if at_limit => msg.clone(),
            ("error", true) => "Failed".to_string(),
            ("error", false) => format!("Failed: {msg}"),
            (_, false) => msg.clone(),
            _ if asks => "Asks for your permission".to_string(),
            _ if fallback.is_empty() => "Waiting for you".to_string(),
            _ => fallback.clone(),
        };
        let target = id.to_string();
        let posted = cfg.desktop_notifications
            && os::post(&os::Notice {
                title: &name,
                subtitle: &place,
                body: &body,
                target: Some(&target),
                choices: asks,
                always: false,
                picture,
            });
        if !in_front && let Some(w) = self.wins.get(&wid) {
            w.window
                .request_user_attention(Some(UserAttentionType::Informational));
        }
        if posted {
            return;
        }
        if !in_front {
            eprintln!("ring: notification (needs Ringmaster.app): {name}: {body}");
            return;
        }
        if cfg.agent_toasts {
            let app = if app.is_empty() {
                "agent".to_string()
            } else {
                app
            };
            let title = match after.as_str() {
                "done" => format!("{app} finished"),
                _ if at_limit => format!("{app} stopped at its limit"),
                "error" => format!("{app} failed"),
                _ => format!("{app} needs you"),
            };
            let body = [msg.as_str(), place.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            self.push_toast(title, body, &after, Some((wid, id)));
            if let Some(t) = self.toasts.first_mut() {
                t.allow = asks;
            }
        }
    }

    fn push_toast(
        &mut self,
        title: String,
        body: String,
        state: &str,
        target: Option<(WindowId, PaneId)>,
    ) {
        let (_, tone) = sidebar::mark_for(state);
        // Needing you stays up longer than finishing.
        let secs = if tone == sidebar::Tone::Alert { 15 } else { 6 };
        // One toast per pane: a newer state replaces the older one.
        self.toasts
            .retain(|t| target.is_none() || t.target != target);
        self.toasts.insert(
            0,
            Toast {
                id: self.next_toast,
                title,
                body,
                tone,
                target,
                action: None,
                allow: false,
                button: None,
                peer: None,
                until: Instant::now() + Duration::from_secs(secs),
            },
        );
        self.next_toast += 1;
        self.toasts.truncate(4);
        self.redraw_all();
    }

    /// An agent wants to message an agent it isn't linked with: the user
    /// decides (notification with Allow / Always / Deny; else a toast).
    fn on_peer_ask(&mut self, ev: &serde_json::Value) {
        let id = ev["id"].as_u64().unwrap_or(0);
        let from = ev["from_name"].as_str().unwrap_or("An agent");
        let to = ev["to_name"].as_str().unwrap_or("another agent");
        let text: String = ev["text"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(300)
            .collect();
        let title = format!("{from} → {to}");
        let subtitle = "wants to send a message";
        let target = format!("peer:{id}");
        let posted = os::post(&os::Notice {
            title: &title,
            subtitle,
            body: &text,
            target: Some(&target),
            choices: true,
            always: true,
            picture: None,
        });
        if posted {
            return;
        }
        self.push_toast(title, text, "blocked", None);
        if let Some(t) = self.toasts.first_mut() {
            t.allow = true;
            t.peer = Some(id);
        }
    }

    /// An agent's `ring agent start` waits on this: the person trusts (or
    /// not) the project's ringmaster.toml setup for the helper's worktree.
    fn ask_trust(&mut self, q: u64, dir: &str, summary: &str, schedule: &str) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let answer = move |allow| drop(core.request(daemon::proto::Op::TrustAnswer { q, allow }));
        let wid = self
            .key_win
            .into_iter()
            .chain(self.active)
            .chain(self.wins.keys().copied())
            .find(|id| {
                self.quick != Some(*id)
                    && self
                        .wins
                        .get(id)
                        .is_some_and(|w| !w.retired && w.closed_until.is_none())
            });
        let Some(w) = wid.and_then(|id| self.wins.get(&id)) else {
            return answer(false);
        };
        let (whom, why, yes) = match schedule {
            "" => {
                os::notify("An agent asks to run project setup", dir);
                let why = "An agent started a helper here.".to_string();
                ("a helper agent".to_string(), why, "Trust and Start")
            }
            name => {
                let why = format!("Every run of \u{201c}{name}\u{201d} gets a new worktree.");
                ("a schedule".to_string(), why, "Trust")
            }
        };
        os::confirm_answer(
            &w.window,
            &format!("Trust project settings in {dir} for {whom}?"),
            &format!(
                "{why} ringmaster.toml asks for:\n{summary}\nOnly continue if you trust this project."
            ),
            yes,
            answer,
        );
    }

    /// The user's answer to an agent-to-agent message (`os::ALLOW`,
    /// `os::ALWAYS`, `os::DENY`; a click on the notification only shows
    /// the app).
    fn answer_peer(&mut self, id: u64, action: &str) {
        if ![os::ALLOW, os::ALWAYS, os::DENY].contains(&action) {
            return;
        }
        let result = self.core_client().and_then(|c| {
            c.call(daemon::proto::Op::PeerAnswer {
                ask: id,
                allow: action != os::DENY,
                always: action == os::ALWAYS,
                from: None,
            })
            .map_err(|e| e.message)
        });
        if let Err(e) = result {
            self.error_toast("Couldn't pass the message on", &e);
        }
    }

    /// Other core agents `key` (a core id) could be linked with, for its
    /// menu: (id, label, linked now).
    fn link_choices(&self, key: &str) -> Vec<(String, String, bool)> {
        let Some(me) = self.core_infos.iter().find(|i| i.id == key) else {
            return Vec::new();
        };
        self.core_infos
            .iter()
            .filter(|i| i.id != key && i.state == "live")
            .filter(|i| {
                i.status.as_ref().is_some_and(|s| !s.app.is_empty())
                    || i.command
                        .split_whitespace()
                        .next()
                        .is_some_and(|c| agents::is_agent(c.rsplit('/').next().unwrap_or(c)))
            })
            .map(|i| {
                let label = match &i.name {
                    Some(n) => format!("{n} ({})", i.id),
                    None => {
                        let app = i.status.as_ref().map(|s| s.app.clone()).unwrap_or_default();
                        format!(
                            "{} ({})",
                            agents::display_name(if app.is_empty() { "agent" } else { &app }),
                            i.id
                        )
                    }
                };
                (i.id.clone(), label, me.links.contains(&i.id))
            })
            .collect()
    }

    /// Links two agents (or unlinks them) as the user.
    fn link_agents(&mut self, a: &str, b: &str, on: bool) {
        let result = self.core_client().and_then(|c| {
            c.call(daemon::proto::Op::Link {
                a: a.to_string(),
                b: b.to_string(),
                on,
                from: None,
            })
            .map_err(|e| e.message)
        });
        match result {
            Ok(_) => {
                self.refresh_core_infos();
                let what = if on { "Linked" } else { "Unlinked" };
                self.push_toast(format!("{what} {a} and {b}"), String::new(), "idle", None);
            }
            Err(e) => self.error_toast("Couldn't link the agents", &e),
        }
    }

    /// A notification's click or Allow button (the app may be in the
    /// background: Allow answers without bringing it forward).
    fn on_notice(&mut self, action: &str, pane: PaneId) {
        if action == os::ALLOW || action == os::DENY {
            self.answer_agent(pane, action == os::ALLOW);
            return;
        }
        self.show_pane(pane);
    }

    /// Brings the window with `pane` forward and shows the pane.
    fn show_pane(&mut self, pane: PaneId) {
        if !self.activate_pane_window(pane) {
            return;
        }
        if let Some(w) = win!(self) {
            w.reveal(pane);
            w.window.focus_window();
            w.window.request_redraw();
        }
    }

    /// Looks at an agent pane's screen for a permission dialog (any
    /// agent: `agents::find_dialog`). One that appears makes the pane
    /// "blocked, permission" (with a notification) unless the agent said
    /// so itself; when it goes, the agent's own state comes back.
    fn check_dialog(&mut self, id: PaneId) {
        let Some(p) = self.wins.values().find_map(|w| w.panes.get(&id)) else {
            return;
        };
        let app = p
            .status
            .as_ref()
            .map(|s| s.app.clone())
            .filter(|a| !a.is_empty());
        let program = pane_program(p, &self.core_infos);
        let agent = app.is_some()
            || program
                .as_deref()
                .is_some_and(|n| agents::is_agent(n) || agents::is_agent_host(n));
        let dialog = agent
            .then(|| agents::find_dialog(&p.term.screen_text()))
            .flatten();
        let told = p.status.as_ref().is_some_and(|s| s.state == "blocked");
        match (dialog, p.asked_on_screen.is_some()) {
            // The agent reported it already (Claude Code's hook).
            (Some(_), _) if told => {}
            (Some(d), _) => {
                let before = p.status.clone();
                let app = app.or(program).unwrap_or_default();
                let report = engine::status::Report {
                    state: "blocked".into(),
                    kind: Some("permission".into()),
                    app,
                    msg: d.question,
                    ..Default::default()
                };
                if self.activate_pane_window(id) {
                    self.on_status(id, report);
                    if let Some(p) = self.wins.values_mut().find_map(|w| w.panes.get_mut(&id)) {
                        p.asked_on_screen = Some(before);
                    }
                }
            }
            (None, true) => {
                let before = self
                    .wins
                    .values_mut()
                    .find_map(|w| w.panes.get_mut(&id))
                    .and_then(|p| p.asked_on_screen.take())
                    .flatten();
                let report = before.unwrap_or_else(|| engine::status::Report {
                    state: "clear".into(),
                    ..Default::default()
                });
                if self.activate_pane_window(id) {
                    self.on_status(id, report);
                }
            }
            (None, false) => {}
        }
    }

    /// Answers an agent's permission dialog: Allow presses Enter, but only
    /// while the dialog is on its screen with the selection on the
    /// approving choice (so a stale button never types into anything
    /// else); Deny presses Esc while a dialog shows. Otherwise the pane is
    /// shown with a note.
    fn answer_agent(&mut self, pane: PaneId, allow: bool) {
        let chat = self
            .wins
            .values()
            .find_map(|w| w.panes.get(&pane))
            .and_then(|p| p.term.chat.as_ref())
            .and_then(|c| c.yes_no(allow, ""));
        if let Some(a) = chat {
            self.chat_send(pane, &a);
            return;
        }
        let dialog = self
            .wins
            .values()
            .find_map(|w| w.panes.get(&pane))
            .and_then(|p| agents::find_dialog(&p.term.screen_text()));
        let keys: &[u8] = match &dialog {
            Some(d) if allow && d.ready => b"\r",
            Some(_) if !allow => b"\x1b",
            _ => &[],
        };
        if keys.is_empty() {
            self.show_pane(pane);
            let (title, body) = match dialog {
                Some(_) => ("Choose in the terminal", "The selection isn't on Allow"),
                None => (
                    "Nothing to answer",
                    "The agent isn't asking for a permission now",
                ),
            };
            let wid = self.active;
            self.push_toast(title.into(), body.into(), "idle", wid.map(|w| (w, pane)));
            return;
        }
        if let Some(p) = self.wins.values_mut().find_map(|w| w.panes.get_mut(&pane)) {
            p.pty.write(keys);
        }
        self.dialog_due.insert(pane, Instant::now() + DIALOG_CHECK);
    }

    fn toast_click(&mut self, event_loop: &ActiveEventLoop, id: u64, part: chrome::ToastPart) {
        let Some(i) = self.toasts.iter().position(|t| t.id == id) else {
            return;
        };
        let toast = self.toasts.remove(i);
        if matches!(part, chrome::ToastPart::Allow | chrome::ToastPart::Deny) {
            if let Some(id) = toast.peer {
                let allow = part == chrome::ToastPart::Allow;
                self.answer_peer(id, if allow { os::ALLOW } else { os::DENY });
            } else if let Some((_, pane)) = toast.target {
                self.answer_agent(pane, part == chrome::ToastPart::Allow);
            }
            self.redraw_all();
            return;
        }
        let close = part == chrome::ToastPart::Close;
        if !close && let Some(action) = &toast.action {
            self.perform(event_loop, action);
        }
        if !close && let Some((w, p)) = toast.target {
            self.focus_window(w);
            if let Some(win) = self.wins.get_mut(&w) {
                win.reveal(p);
            }
        }
        self.redraw_all();
    }

    /// Terminal mode on or off in every window (not the quick terminal),
    /// kept for new windows and the next launch.
    fn set_terminal_mode(&mut self, on: bool) {
        let quick = self.quick;
        for (id, w) in self.wins.iter_mut() {
            if Some(*id) == quick || w.bare == on {
                continue;
            }
            w.bare = on;
            // A fold under way ends where it was going.
            if let Some((_, false)) = w.side_slide.take() {
                w.sidebar_cols = 0;
            }
            w.relayout();
            w.window.request_redraw();
        }
        if self.ui.terminal_mode != on {
            self.ui.terminal_mode = on;
            self.save_ui();
        }
        if !on {
            self.refresh_core_infos();
        }
    }

    /// Animation frame for spinners (10 a second).
    fn tick(&self) -> usize {
        (self.started.elapsed().as_millis() / 100) as usize
    }

    /// Lifecycle news from the core: refresh the sidebar's list soon
    /// (events can come in bursts).
    fn on_core_event(&mut self, ev: &serde_json::Value) {
        if ev["ev"] == "peer_ask" {
            self.on_peer_ask(ev);
        }
        if ev["ev"] == "scheduled" {
            let text = |k: &str| ev[k].as_str().unwrap_or_default();
            self.show_scheduled(text("t"), PathBuf::from(text("folder")));
        }
        if ev["ev"] == "awake" {
            self.core_awake = ev["on"] == true;
            self.redraw_all();
            return;
        }
        // An agent answered its helper's permission dialog: say so.
        if ev["ev"] == "answered"
            && let Some(from) = ev["from"].as_str()
        {
            let name = |t: &str| {
                self.core_infos
                    .iter()
                    .find(|i| i.id == t)
                    .and_then(|i| i.name.clone())
                    .map_or(t.to_string(), |n| format!("{n} ({t})"))
            };
            let helper = name(ev["t"].as_str().unwrap_or("?"));
            let what = ev["command"]
                .as_str()
                .or(ev["question"].as_str())
                .unwrap_or("a permission")
                .to_string();
            let verb = if ev["allow"] == true {
                "allowed"
            } else {
                "denied"
            };
            let pane = ev["t"]
                .as_str()
                .and_then(|t| self.core_routes.lock().ok()?.get(t).copied());
            let target = pane.and_then(|p| {
                self.wins
                    .iter()
                    .find(|(_, w)| w.panes.contains_key(&p))
                    .map(|(wid, _)| (*wid, p))
            });
            self.push_toast(
                format!("{} {verb} for {helper}", name(from)),
                what,
                "idle",
                target,
            );
        }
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
    /// Core terminals of closed panes, tabs and windows that Undo can
    /// still bring back: not background terminals.
    fn undoable_terminals(&self) -> std::collections::HashSet<String> {
        let stashed = self.stash.values().map(|s| &s.pane);
        let tabs = self
            .tab_stash
            .values()
            .flat_map(|t| t.panes.iter().map(|(_, p)| p));
        let windows = self
            .wins
            .values()
            .filter(|w| w.closed_until.is_some())
            .flat_map(|w| w.panes.values());
        stashed
            .chain(tabs)
            .chain(windows)
            .filter_map(|p| p.pty.core_id().map(str::to_string))
            .collect()
    }

    /// The panes of tab `t` when it is split, for the sidebar: each with
    /// its place on the tab's screen. Empty for a tab of one pane.
    fn split_panes(&self, w: &Win, t: workspace::TabId) -> Vec<sidebar::PaneInfo<PaneId>> {
        let (layout, focused) = if t == w.book.current {
            (&w.layout, w.focused)
        } else {
            match w.book.parked().find(|(id, _)| *id == t) {
                Some((_, s)) => (&s.layout, s.focused),
                None => return Vec::new(),
            }
        };
        if layout.len() < 2 {
            return Vec::new();
        }
        layout
            .panes()
            .into_iter()
            .filter_map(|id| {
                let p = w.panes.get(&id)?;
                let icon = match (&p.status, pane_tool(p, &self.core_infos)) {
                    (Some(s), _) if !s.app.is_empty() => s.app.clone(),
                    (_, Some(tool)) => tool.into(),
                    _ => pane_program(p, &self.core_infos).unwrap_or_default(),
                };
                let detail = p
                    .status
                    .as_ref()
                    .filter(|s| s.state != "idle")
                    .map(|s| sidebar::state_words(s.shown()).to_string())
                    .unwrap_or_default();
                Some(sidebar::PaneInfo {
                    id,
                    title: p.title(),
                    icon,
                    detail,
                    mark: p.badge().map(|b| b.1),
                    focused: id == focused,
                })
            })
            .collect()
    }

    /// What the headings of Changes say about their repositories: branch,
    /// a merge that stopped, how the pull request stands.
    fn repo_words(&self, wid: WindowId) -> HashMap<PathBuf, (String, pr::brief::Tone)> {
        use pr::brief::{Found, Tone};
        let view = self.wins.get(&wid).and_then(|w| w.changes.as_ref());
        let repos = view.map(|v| v.repos.as_slice()).unwrap_or_default();
        let mut words = HashMap::new();
        for r in repos {
            let found = match self.user.config.pull_request_status {
                true => self.pr_brief(&r.path),
                false => Found::Nothing,
            };
            let branch = || sidebar::git_branch_cached(&r.path).unwrap_or_default();
            let word = match (&r.error, &r.stopped, found) {
                (Some(e), ..) => (e.lines().next().unwrap_or_default().into(), Tone::Bad),
                (_, Some(s), _) => (s.title(), Tone::Bad),
                (_, _, Found::Pr(b)) => (format!("{} {}", b.name(), b.word), b.tone),
                _ => (branch(), Tone::Quiet),
            };
            words.insert(r.path.clone(), word);
        }
        words
    }

    /// What is known about the pull request of the branch in `root`; a new
    /// answer draws the windows again.
    fn pr_brief(&self, root: &std::path::Path) -> pr::brief::Found {
        let Some(branch) = sidebar::git_branch_cached(root) else {
            return pr::brief::Found::Nothing;
        };
        let tx = self.proxy.clone();
        pr::brief::cached(root, &branch, move || {
            let _ = tx.send_event(UserEvent::PullRequest);
        })
    }

    fn sidebar_rows(&self, current: WindowId) -> Vec<sidebar::Row<Spot, PaneId>> {
        use sidebar::{AgentInfo, BackgroundInfo, Click, SpaceInfo, TabInfo};
        let mut ids: Vec<(usize, WindowId)> = self
            .open_windows()
            .filter(|(id, _)| Some(**id) != self.quick)
            .map(|(id, w)| (w.ns_id, *id))
            .collect();
        ids.sort();
        let home = dirs::home_dir()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_else(|| "\0".into());
        let shown = sidebar::RowLayout::parse(&self.user.config.sidebar_space_row);
        let (wants_sync, wants_pr) = (shown.uses("sync"), shown.uses("pr"));
        let wants_ports = shown.uses("ports");
        let mut spaces = Vec::new();
        for (_, id) in ids {
            let w = &self.wins[&id];
            if w.empty {
                continue;
            }
            for space in &w.book.spaces {
                let tab_ids = w.book.tabs_of(space.id);
                let all: Vec<PaneId> = tab_ids.iter().flat_map(|t| w.panes_of_tab(*t)).collect();
                let at = w.book.space_tab(space.id).unwrap_or(w.book.current);
                let is_current = id == current && space.id == w.book.current_space();
                // Its terminals, listed under it (a tab: the logo and state
                // of its focused pane's agent or program).
                let tabs: Vec<TabInfo<Spot, PaneId>> = tab_ids
                    .iter()
                    .filter(|t| !w.is_ghost(**t))
                    .map(|t| {
                        let pane = w.tab_focus(*t).and_then(|p| w.panes.get(&p));
                        let icon = pane
                            .and_then(|p| match &p.status {
                                Some(s) if !s.app.is_empty() => Some(s.app.clone()),
                                _ => pane_tool(p, &self.core_infos)
                                    .map(String::from)
                                    .or_else(|| pane_program(p, &self.core_infos)),
                            })
                            .unwrap_or_default();
                        let detail = pane
                            .and_then(|p| p.status.as_ref())
                            .filter(|s| s.state != "idle")
                            .map(|s| sidebar::state_words(s.shown()).to_string())
                            .unwrap_or_default();
                        TabInfo {
                            window: (id, *t),
                            title: w.tab_title(*t),
                            current: id == current && *t == w.book.current,
                            mark: w.mark_of(&w.panes_of_tab(*t)).map(|b| b.1),
                            icon,
                            detail,
                            panes: self.split_panes(w, *t),
                            expanded: !w.folded_tabs.contains(t),
                        }
                    })
                    .collect();
                let dir = w.space_cwd(space.id);
                let real_tabs = tab_ids.iter().filter(|t| !w.is_ghost(**t)).count();
                let mut fields: sidebar::Fields = vec![
                    (
                        "machine".into(),
                        space
                            .machine
                            .as_ref()
                            .map(|m| format!("⇄ {}", machines::label(m)))
                            .unwrap_or_default(),
                    ),
                    (
                        "tabs".into(),
                        match real_tabs {
                            0 | 1 => String::new(),
                            n => format!("{n} tabs"),
                        },
                    ),
                ];
                if space.muted {
                    fields.push(("muted".into(), "muted".into()));
                }
                if space.pinned {
                    fields.push(("pinned".into(), "pinned".into()));
                }
                if space.asleep.is_some() {
                    fields.push(("asleep".into(), "asleep".into()));
                }
                if wants_ports {
                    let ports = self.glance.ports.iter();
                    let ports = ports.filter(|(id, _)| all.contains(id));
                    let text = top::numbers(ports.map(|(_, p)| p.number));
                    fields.push(("ports".into(), text));
                }
                if let Some(d) = &dir {
                    let path = d.to_string_lossy();
                    fields.push(("folder".into(), sidebar::short_place(&path)));
                    fields.push(("path".into(), path.replace(&home, "~")));
                    // A machine space's folder is on this Mac: no branch.
                    if space.machine.is_none()
                        && let Some(b) = sidebar::git_branch_cached(d)
                    {
                        fields.push(("branch".into(), format!("⎇ {b}")));
                        // Counting runs git, so only when a row shows it.
                        if wants_sync && let Some(sync) = sidebar::git_sync_cached(d) {
                            fields.push(("sync".into(), sync));
                        }
                        let task = wants_pr.then(|| taskfolder::read(d)).flatten();
                        let roots = match &task {
                            Some(t) => t.repos.iter().map(|r| d.join(r)).collect(),
                            None => vec![d.clone()],
                        };
                        let pulls = roots.iter().filter(|_| wants_pr);
                        let pulls = pulls.filter_map(|r| match self.pr_brief(r) {
                            pr::brief::Found::Pr(b) => Some(b.short()),
                            _ => None,
                        });
                        let pulls = pulls.collect::<Vec<_>>().join(" ");
                        if !pulls.is_empty() {
                            fields.push(("pr".into(), pulls));
                        }
                    }
                }
                let info = SpaceInfo {
                    fields,
                    child: space.group().is_some(),
                    name: w.space_label(space.id),
                    at: (id, at),
                    current: is_current,
                    mark: w.mark_of(&all).map(|b| b.1),
                    tabs,
                    expanded: !space.collapsed,
                };
                spaces.push((info, w.book.at_top(space)));
            }
        }

        // The pinned ones of every window; the rest keeps its order.
        spaces.sort_by_key(|s| !s.1);
        let spaces: Vec<SpaceInfo<Spot, PaneId>> = spaces.into_iter().map(|s| s.0).collect();

        let mut agents = Vec::new();
        let mut shown = self.undoable_terminals();
        for (wid, w) in self.open_windows() {
            for (pid, p) in &w.panes {
                if let Some(t) = p.pty.core_id() {
                    shown.insert(t.to_string());
                }
                if w.peek == Some(*pid) {
                    continue;
                }
                // Every pane an agent runs in: one that reports its state,
                // or whose program in front is a known agent (quiet: no
                // state). A finished one already looked at is quiet too.
                let program = pane_program(p, &self.core_infos);
                let (state, app) = match &p.status {
                    Some(s) => {
                        let quiet = s.state == "idle" || (s.state == "done" && p.status_seen);
                        let app = if s.app.is_empty() {
                            program.clone().unwrap_or_default()
                        } else {
                            s.app.clone()
                        };
                        (
                            if quiet {
                                String::new()
                            } else {
                                s.shown().to_string()
                            },
                            app,
                        )
                    }
                    None => match program.filter(|n| agents::is_agent(n)) {
                        Some(n) => (String::new(), n),
                        None => continue,
                    },
                };
                let folder = Self::pane_cwd(p)
                    .map(|c| sidebar::short_place(&c.to_string_lossy()))
                    .unwrap_or_default();
                let mut fields: sidebar::Fields = vec![
                    ("folder".into(), folder.clone()),
                    ("title".into(), p.title()),
                    (
                        "terminal".into(),
                        p.pty.core_id().unwrap_or_default().to_string(),
                    ),
                ];
                if let Some(info) = p
                    .pty
                    .core_id()
                    .and_then(|t| self.core_infos.iter().find(|i| i.id == t))
                {
                    for (k, v) in &info.labels {
                        fields.push((format!("${k}"), v.clone()));
                    }
                }
                // Where it is: space and tab (a tab title that just says
                // the app again is left out).
                let place = match w.tab_of_pane(*pid) {
                    Some(t) => {
                        let space = w.book.tab(t).map(|t| t.space).unwrap_or(0);
                        let space = w.space_label(space);
                        fields.push(("space".into(), space.clone()));
                        fields.push(("tab".into(), w.tab_title(t)));
                        // Beside another agent its own title says more.
                        let tab = w.tab_name(t).unwrap_or_else(|| p.title());
                        if tab == space || tab.contains(&app) || tab.is_empty() {
                            space
                        } else {
                            format!("{space} · {tab}")
                        }
                    }
                    None => folder,
                };
                agents.push(AgentInfo {
                    progress: p
                        .status
                        .as_ref()
                        .filter(|_| !state.is_empty())
                        .and_then(|s| s.progress),
                    state,
                    app,
                    place,
                    at: Click::Pane((*wid, 0), *pid),
                    fields,
                    key: p
                        .pty
                        .core_id()
                        .map_or_else(|| format!("p{pid}"), str::to_string),
                    pinned: None,
                    parent: p
                        .pty
                        .core_id()
                        .and_then(|t| self.core_infos.iter().find(|i| i.id == t))
                        .and_then(|i| i.parent.clone()),
                });
            }
        }
        let mut background = Vec::new();
        for i in self.core_infos.iter().filter(|i| !shown.contains(&i.id)) {
            let place = sidebar::short_place(i.where_.as_deref().unwrap_or(&i.cwd));
            let program = i
                .foreground
                .clone()
                .or_else(|| i.command.split_whitespace().next().map(str::to_string))
                .map(|p| p.rsplit('/').next().unwrap_or(&p).to_string());
            let agent_app = match &i.status {
                Some(s) if !s.app.is_empty() => Some(s.app.clone()),
                Some(_) => program.clone(),
                None => program.clone().filter(|n| agents::is_agent(n)),
            };
            match agent_app {
                Some(app) => agents.push(AgentInfo {
                    state: i
                        .status
                        .as_ref()
                        .map(|s| s.shown().to_string())
                        .filter(|s| s != "idle")
                        .unwrap_or_default(),
                    app,
                    place: format!("{place} ({})", i.id),
                    progress: i.status.as_ref().and_then(|s| s.progress),
                    at: Click::Open(i.id.clone()),
                    fields: [
                        ("folder".to_string(), place.clone()),
                        ("title".to_string(), i.title.clone()),
                        ("terminal".to_string(), i.id.clone()),
                    ]
                    .into_iter()
                    .chain(i.labels.iter().map(|(k, v)| (format!("${k}"), v.clone())))
                    .collect(),
                    key: i.id.clone(),
                    pinned: None,
                    parent: i.parent.clone(),
                }),
                _ => background.push(BackgroundInfo {
                    place: place.clone(),
                    id: i.id.clone(),
                    label: i
                        .name
                        .clone()
                        .or_else(|| i.foreground.clone())
                        .unwrap_or_else(|| i.command.clone()),
                }),
            }
        }
        let on: Vec<String> = self
            .wins
            .get(&current)
            .map(|w| {
                w.book
                    .spaces
                    .iter()
                    .filter_map(|s| s.machine.clone())
                    .collect()
            })
            .unwrap_or_default();
        let machines: Vec<sidebar::MachineInfo> = self
            .user
            .config
            .machines
            .iter()
            .map(|m| sidebar::MachineInfo {
                target: m.clone(),
                open: on.contains(m),
            })
            .collect();
        for a in &mut agents {
            a.pinned = self.ui.pinned.iter().position(|k| *k == a.key);
        }
        let layouts = sidebar::Layouts {
            space: sidebar::RowLayout::parse(&self.user.config.sidebar_space_row),
            agent: sidebar::RowLayout::parse(&self.user.config.sidebar_agent_row),
        };
        let mut rows = self.tool_rows();
        rows.extend(sidebar::build(
            &spaces,
            &agents,
            &background,
            &machines,
            &layouts,
        ));
        sidebar::show_archived(&mut rows, archived_count(false));
        rows
    }

    /// What a plugin command learns about where it was started from.
    fn plugin_context(&self) -> Vec<(&'static str, String)> {
        let mut extra = Vec::new();
        let mut ctx = serde_json::Map::new();
        if let Some(w) = win_ref!(self)
            && let Some(p) = w.panes.get(&w.focused)
        {
            if let Some(t) = p.pty.core_id() {
                extra.push(("RING_PLUGIN_TERMINAL", t.to_string()));
                ctx.insert("terminal".into(), t.into());
            }
            if let Some(cwd) = Self::pane_cwd(p) {
                let cwd = cwd.to_string_lossy().into_owned();
                extra.push(("RING_PLUGIN_CWD", cwd.clone()));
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
            "RING_PLUGIN_CONTEXT_JSON",
            serde_json::Value::Object(ctx).to_string(),
        ));
        extra
    }

    fn run_plugin_action(&mut self, name: &str) -> bool {
        let Some((p, action)) = daemon::plugins::find_action(name) else {
            eprintln!("ring: no plugin action {name}");
            return false;
        };
        let mut extra = self.plugin_context();
        extra.push(("RING_PLUGIN_ACTION_ID", name.to_string()));
        match p.spawn(&action.command, &p.env(&extra)) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("ring: plugin: {e}");
                false
            }
        }
    }

    /// A new tab running Ringmaster's editor (or, for a picture or PDF,
    /// its viewer) on `path` (relative to the
    /// focused terminal's folder; empty = its file finder). Started
    /// straight in the core (no shell in between, so it opens at once);
    /// without the core it is typed into a new tab's shell.
    fn open_editor(&mut self, path: &str) {
        self.open_editor_at(path, None);
    }

    fn open_editor_at(&mut self, path: &str, line: Option<usize>) {
        let here = if win_ref!(self).is_some_and(|w| !w.empty) {
            self.inherited_cwd(true)
        } else {
            self.user.config.start_dir()
        };
        let file = (!path.is_empty()).then(|| {
            let p = std::path::Path::new(path);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                here.join(p)
            }
        });
        // The project folder: the file's folder (its repository is found
        // by the editor), else here.
        let cwd = file
            .as_ref()
            .and_then(|f| f.parent().map(std::path::Path::to_path_buf))
            .filter(|d| d.is_dir())
            .unwrap_or(here);
        // Pictures and PDFs open in the viewer.
        let tool = if line.is_none() && file.as_deref().is_some_and(viewer::handles) {
            "view"
        } else {
            "edit"
        };
        let mut argv = vec!["ring".to_string(), tool.to_string()];
        if tool == "edit" {
            // A file it refuses (not UTF-8...) would close the tab at once:
            // the editor shows why and waits for a key instead.
            argv.push(editor::HOLD_ERRORS.to_string());
        }
        if let Some(f) = &file {
            argv.push(match line {
                Some(n) => format!("{}:{n}:1", f.display()),
                None => f.to_string_lossy().into_owned(),
            });
        }
        let name = file
            .as_ref()
            .and_then(|f| f.file_name())
            .map_or("Editor".to_string(), |n| n.to_string_lossy().into_owned());
        self.open_tool(argv, name, cwd);
    }

    /// Opens a tab with one of Ringmaster's own programs (`ring edit`...),
    /// straight in the core, without a shell. One that is open in this
    /// space is shown instead.
    fn open_tool(&mut self, argv: Vec<String>, name: String, cwd: PathBuf) {
        if let Some(id) = self.open_already(&argv, &cwd) {
            self.show_pane(id);
            let pane = win!(self).and_then(|w| w.panes.get_mut(&id));
            if let (Some(p), Some(go)) = (pane, tui::tool::go_to(&argv)) {
                p.pty.write(go.as_bytes());
            }
            return;
        }
        self.start_tool(argv, name, cwd);
    }

    /// The same in a new tab in any case.
    fn start_tool(&mut self, argv: Vec<String>, name: String, cwd: PathBuf) {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ring"));
        // An error would close the tab at once.
        let mut held = argv.clone();
        if held.get(2).is_none_or(|a| a != editor::HOLD_ERRORS) {
            held.insert(2, editor::HOLD_ERRORS.to_string());
        }
        let mut spec = daemon::server::default_spec(&self.user, &held, cwd.clone());
        spec.program = exe;
        spec.argv = held;
        let started = if self.user.config.core {
            self.core_client().and_then(|c| {
                c.call(daemon::proto::Op::Run(daemon::proto::Run {
                    spec: Some(spec),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    name: Some(name.clone()),
                    window: true,
                    notify: false,
                    ..Default::default()
                }))
                .map_err(|e| e.message)
            })
        } else {
            Err("no core".into())
        };
        let space = win_ref!(self).is_none_or(|w| w.empty);
        let opened = match started {
            Ok(v) => {
                let t = v["id"].as_str().unwrap_or_default().to_string();
                self.new_tab(cwd, Some(t), space).map(|_| ())
            }
            Err(_) => self.new_tab(cwd, None, space).map(|id| {
                let quoted: Vec<String> =
                    argv[1..].iter().map(|a| panels::shell_quote(a)).collect();
                self.type_into(id, &format!("ring {}", quoted.join(" ")));
            }),
        };
        if let Err(e) = opened {
            self.error_toast(&format!("Couldn't open {name}"), &e);
        }
        self.redraw_all();
    }

    /// Starts a plugin pane's command in the core, then shows it as a
    /// split or a tab.
    fn open_plugin_pane(&mut self, name: &str) -> bool {
        let Some((p, entry)) = daemon::plugins::find_pane(name) else {
            eprintln!("ring: no plugin pane {name}");
            return false;
        };
        let mut extra = self.plugin_context();
        extra.push(("RING_PLUGIN_ENTRYPOINT_ID", name.to_string()));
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
                eprintln!("ring: plugin pane {name}: {e}");
                return false;
            }
        };
        if entry.placement == "tab" {
            let ok = self.new_tab(p.root.clone(), Some(t), false);
            if let Err(e) = &ok {
                eprintln!("ring: plugin pane {name}: {e}");
            }
            self.redraw_all();
            ok.is_ok()
        } else {
            self.new_split_with(engine::layout::Direction::Right, Some(t))
        }
    }

    /// Every pane in every window (agents first, then by space and tab)
    /// and every core terminal no window shows: the Go To list.
    fn places(&self, view: Option<activity::View>) -> Vec<palette::Place> {
        use sidebar::Click;
        let mut out: Vec<(u8, palette::Place)> = Vec::new();
        let mut shown = self.undoable_terminals();
        for (wid, w) in self.open_windows() {
            if Some(*wid) == self.quick {
                continue;
            }
            let tabs: Vec<(String, String, PaneId)> = w
                .book
                .spaces
                .iter()
                .flat_map(|sp| {
                    let space = w.space_label(sp.id);
                    w.book.tabs_of(sp.id).into_iter().flat_map(move |t| {
                        let tab = w.tab_title(t);
                        let space = space.clone();
                        w.panes_of_tab(t)
                            .into_iter()
                            .map(move |id| (space.clone(), tab.clone(), id))
                    })
                })
                .collect();
            for (space, tab, id) in tabs {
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
                        tab: None,
                        title: format!("{mark} {}", p.title()).trim_start().into(),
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
                        icon: pane_icon(p, &self.core_infos),
                    },
                ));
            }
        }
        for i in self.core_infos.iter().filter(|i| !shown.contains(&i.id)) {
            let state = i
                .status
                .as_ref()
                .map(|s| s.shown().to_string())
                .unwrap_or_default();
            let urgency = sidebar::urgency(&state);
            out.push((
                urgency,
                palette::Place {
                    tab: None,
                    title: format!(
                        "▸ {} {}",
                        i.id,
                        i.name.clone().unwrap_or_else(|| i.command.clone())
                    ),
                    detail: format!(
                        "background · {} {state}",
                        sidebar::short_place(i.where_.as_deref().unwrap_or(&i.cwd))
                    ),
                    // An agent opens in its space; anything else is looked
                    // at over the tab.
                    to: if i.foreground.as_deref().is_some_and(agents::is_agent)
                        || i.status.as_ref().is_some_and(|s| s.state != "idle")
                    {
                        Click::Open(i.id.clone())
                    } else {
                        Click::Terminal(i.id.clone())
                    },
                    icon: i
                        .status
                        .as_ref()
                        .map(|s| s.app.clone())
                        .filter(|a| !a.is_empty())
                        .or_else(|| i.foreground.clone())
                        .or_else(|| i.command.split_whitespace().next().map(str::to_string))
                        .and_then(|n| icons::find(&n)),
                },
            ));
        }
        // Agents that need you first; otherwise keep window order.
        out.sort_by_key(|(u, _)| std::cmp::Reverse(*u));
        out.into_iter()
            .filter(|(u, _)| view.is_none_or(|v| v.matches(*u)))
            .map(|(_, p)| p)
            .collect()
    }

    /// Runs what a sidebar row does.
    fn sidebar_click(&mut self, event_loop: &ActiveEventLoop, click: sidebar::Click<Spot, PaneId>) {
        if let Some(w) = win!(self) {
            w.side_clicked = Some(Instant::now());
        }
        use sidebar::Click;
        match click {
            Click::Window((w, tab)) => {
                self.focus_window(w);
                let mut open = false;
                if let Some(win) = self.wins.get_mut(&w) {
                    win.show_tab(tab);
                    // Opening a space unfolds it; one without terminals
                    // gets one in its folder right away.
                    let sid = win.book.current_space();
                    if let Some(sp) = win.book.space_mut(sid) {
                        sp.collapsed = false;
                    }
                    open = win.shown_ghost();
                }
                if open {
                    self.perform(event_loop, &Action::NewTab);
                }
                self.redraw_all();
            }
            Click::ToggleSpace((w, tab)) => {
                if let Some(win) = self.wins.get_mut(&w)
                    && let Some(sid) = win.book.tab(tab).map(|t| t.space)
                    && let Some(sp) = win.book.space_mut(sid)
                {
                    sp.collapsed = !sp.collapsed;
                }
                self.redraw_all();
            }
            Click::NewTabIn((w, tab)) => {
                // Show the space, then a terminal in it (its folder).
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.show_tab(tab);
                    let sid = win.book.current_space();
                    if let Some(sp) = win.book.space_mut(sid) {
                        sp.collapsed = false;
                    }
                }
                self.perform(event_loop, &Action::NewTab);
                self.redraw_all();
            }
            Click::ToggleTab((w, tab)) => {
                if let Some(win) = self.wins.get_mut(&w)
                    && !win.folded_tabs.remove(&tab)
                {
                    win.folded_tabs.insert(tab);
                }
                self.redraw_all();
            }
            Click::ClosePane((w, _), pane) => {
                // Focus it, then close it like Cmd+W in a split (asks
                // first if a program runs in it).
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.reveal(pane);
                }
                self.perform(event_loop, &Action::CloseSurface);
            }
            Click::CloseTab((w, tab)) => {
                // Asks first if a program runs in it (like Cmd+W).
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.show_tab(tab);
                }
                self.perform(event_loop, &Action::CloseTab(CloseTabMode::This));
            }
            Click::Pane((w, _), p) => {
                self.activity.read(p);
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.reveal(p);
                }
                self.redraw_all();
            }
            Click::NewSpace => {
                // A menu: make a space, or open / delete a saved one.
                self.show_space_menu(true);
            }
            Click::Archived => {
                // Hangs from the button itself.
                let button = win_ref!(self).and_then(|w| {
                    w.hits
                        .iter()
                        .rev()
                        .find(|(_, u)| matches!(u, Ui::Side(sidebar::Click::Archived)))
                        .map(|(r, _)| *r)
                });
                self.show_archived_spaces(button);
            }
            Click::Member(s, p) => self.open_member(s, p),
            Click::Folder(path) => self.show_folder_space(PathBuf::from(path)),
            Click::Chat(args, dir) => self.continue_session(&args, PathBuf::from(dir)),
            Click::From(what) => {
                self.workspace_from(&what);
            }
            Click::Act(action) => {
                self.perform(event_loop, &action);
            }
            Click::Link(l) => open_outside(&l),
            Click::Machine(target) => self.show_machine_space(&target),
            Click::StopTerminal(t) => {
                self.perform(event_loop, &Action::StopTerminal(t));
            }
            Click::StopBackground => {
                self.perform(event_loop, &Action::StopBackground);
            }
            Click::AddMachine => {
                self.perform(event_loop, &Action::AddMachine);
            }
            Click::ToggleTools => self.toggle_tools(),
            Click::AgentActivity => self.show_feed(activity::View::History),
            Click::NewAgent => self.show_new_menu(true),
            Click::CloseSpace((w, tab)) => {
                // Show it, then close it (asks first if programs run).
                self.focus_window(w);
                if let Some(win) = self.wins.get_mut(&w) {
                    win.show_tab(tab);
                }
                self.perform(event_loop, &Action::CloseSpace);
            }
            Click::Open(t) => {
                if let Err(e) = self.open_terminal_in_space(event_loop, &t) {
                    self.error_toast("Couldn't open the terminal", &e);
                }
                self.on_core_event(&serde_json::Value::Null);
            }
            Click::Terminal(t) => {
                // Look at it over the tab (peek); with no window, open one.
                let cwd = self.user.config.start_dir();
                if win_ref!(self).is_none() {
                    self.attach_next = Some(t);
                    if let Err(e) = self.open_window(event_loop, cwd, None) {
                        eprintln!("ring: open terminal: {e}");
                    }
                    self.attach_next = None;
                } else {
                    self.perform(event_loop, &Action::PeekTerminal(t));
                }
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
                // when Ringmaster isn't in front.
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
            Request::CommandStart => {
                if let Some(p) = w.panes.get_mut(&id) {
                    p.command = Some((Instant::now(), p.title()));
                    p.ran = p.term.title.clone();
                }
            }
            Request::Prompt => {
                let ran = w.panes.get_mut(&id).and_then(|p| {
                    let (at, what) = p.command.take()?;
                    // Agents say when they're done themselves.
                    p.status.is_none().then(|| (at.elapsed(), what))
                });
                if let Some(p) = w.panes.get_mut(&id)
                    && p.status.take().is_some()
                {
                    w.update_title();
                    w.window.request_redraw();
                }
                if let Some((took, what)) = ran {
                    self.command_done(id, took, &what);
                }
            }
        }
    }

    /// A long command finished in pane `id`: a toast if its window is in
    /// front but the pane isn't shown or focused, a notification (and a
    /// Dock bounce) if Ringmaster is in the background. Nothing if you
    /// are looking at it or it was quick.
    fn command_done(&mut self, id: PaneId, took: Duration, what: &str) {
        let after = self.user.config.command_notify_after;
        if after == 0 || took < Duration::from_secs(after) {
            return;
        }
        // An agent that quit: it said itself when it was done or needed you.
        if what.split_whitespace().next().is_some_and(agents::is_agent) {
            return;
        }
        let notify_os = self.user.config.desktop_notifications;
        let Some(w) = win_ref!(self) else { return };
        let looking = w.has_focus && w.focused == id && w.layout.panes().contains(&id);
        if looking {
            return;
        }
        let wid = w.window.id();
        let in_front = w.has_focus;
        let secs = took.as_secs();
        let time = match secs {
            s if s < 60 => format!("{s} s"),
            s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
            s => format!("{} h {} min", s / 3600, s % 3600 / 60),
        };
        let what = if what.trim().is_empty() {
            "A command"
        } else {
            what.trim()
        };
        let title = format!("{what} finished");
        let body = format!("after {time}");
        if in_front {
            self.push_toast(title, body, "done", Some((wid, id)));
        } else {
            if notify_os {
                notify(&title, &body);
            }
            if let Some(w) = win_ref!(self) {
                w.window
                    .request_user_attention(Some(UserAttentionType::Informational));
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
        // The peeked terminal: closing it only stops looking (the core
        // keeps it); if its program ended, it is simply gone.
        if w.peek == Some(id) {
            if undoable {
                w.close_peek();
            } else {
                w.end_peek();
            }
            return;
        }
        // A pane of a hidden tab (its shell exited): taken out of that
        // tab without showing it.
        if !w.layout.panes().contains(&id)
            && let Some(tab) = w.tab_of_pane(id)
        {
            let wid = w.window.id();
            if w.panes_of_tab(tab).len() == 1 {
                self.close_tab(event_loop, wid, tab, undoable, true);
                return;
            }
            if let Some((_, t)) = w.book.parked_mut().find(|(t, _)| *t == tab) {
                t.layout.remove(id);
                if t.focused == id {
                    t.focused = t.layout.panes()[0];
                }
                t.zoomed = false;
            }
            w.panes.remove(&id);
            w.window.request_redraw();
            return;
        }
        if w.layout.panes().len() == 1 {
            // The tab's last pane: the tab goes (the window's last tab
            // closes the window).
            let (wid, tab) = (w.window.id(), w.book.current);
            self.close_tab(event_loop, wid, tab, undoable, true);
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
        self.split_at(dir, cwd, existing).is_some()
    }

    /// Splits the focused pane: a new shell in `cwd` (or core terminal
    /// `existing`) goes beside it and gets the focus.
    fn split_at(
        &mut self,
        dir: engine::layout::Direction,
        cwd: PathBuf,
        existing: Option<String>,
    ) -> Option<PaneId> {
        let w = win_ref!(self)?;
        // Start at the current size; relayout fixes it right after.
        let (cols, rows) = w
            .panes
            .get(&w.focused)
            .map(|p| (p.term.cols(), p.term.rows()))
            .unwrap_or((80, 24));
        let (id, pane) = match self.open_pane(cols, rows, cwd, existing) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("ring: split: {e}");
                return None;
            }
        };
        let w = win!(self)?;
        w.panes.insert(id, pane);
        w.layout.split(w.focused, id, dir);
        w.set_focus(id);
        w.zoomed = false;
        w.update_title();
        w.relayout();
        Some(id)
    }

    /// Types `cmd` and Enter into pane `id`'s shell once it shows its
    /// first prompt (OSC 133), or after `TYPE_WAIT` without shell
    /// integration; the pane stays a shell after the program exits.
    fn type_into(&mut self, id: PaneId, cmd: &str) {
        if cmd.trim().is_empty() {
            return;
        }
        if let Some(p) = self.wins.values_mut().find_map(|w| w.panes.get_mut(&id))
            && p.launch.command.is_empty()
        {
            p.launch.command = cmd.to_string();
        }
        self.pending_type
            .insert(id, (format!("{cmd}\r"), Instant::now() + TYPE_WAIT));
    }

    /// Sends typed-ahead commands to panes that are ready (a prompt), or
    /// to all that waited long enough (`all_due`); returns the next due.
    fn flush_typed(&mut self, now: Instant) -> Option<Instant> {
        let ids: Vec<PaneId> = self.pending_type.keys().copied().collect();
        for id in ids {
            let due = self.pending_type[&id].1 <= now;
            let Some(w) = self.wins.values_mut().find(|w| w.panes.contains_key(&id)) else {
                // The pane is gone (closed before it got ready).
                if due {
                    self.pending_type.remove(&id);
                }
                continue;
            };
            let Some(p) = w.panes.get_mut(&id) else {
                continue;
            };
            if (due || !p.term.prompt_lines().is_empty())
                && let Some((text, _)) = self.pending_type.remove(&id)
            {
                p.pty.write(text.as_bytes());
            }
        }
        self.pending_type.values().map(|(_, t)| *t).min()
    }

    /// A core left running by an older Ringmaster with no terminals in it is
    /// stopped before anything attaches, so the next use starts the
    /// current version. (Only an already running core: none is started.)
    fn update_idle_core(&mut self) {
        let Some(stream) = daemon::connect_existing() else {
            return;
        };
        let Ok(client) = daemon::Client::open(stream, |_| {}) else {
            return;
        };
        let old = client
            .call(daemon::proto::Op::Hello)
            .ok()
            .and_then(|v| v["version"].as_str().map(String::from))
            .is_some_and(|v| v != env!("CARGO_PKG_VERSION"));
        let empty = client
            .call(daemon::proto::Op::Ls { all: true })
            .ok()
            .and_then(|v| v.as_array().map(|a| a.is_empty()))
            .unwrap_or(false);
        if old && empty {
            let _ = client.call(daemon::proto::Op::Stop);
            let deadline = Instant::now() + Duration::from_secs(3);
            while daemon::connect_existing().is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// After launch: says when the core is an older version (Restart Core
    /// updates it), and offers to stop shells left by earlier windows.
    fn check_core_after_launch(&mut self, event_loop: &ActiveEventLoop) {
        let Some(client) = self.core.clone() else {
            return;
        };
        let hello = client.call(daemon::proto::Op::Hello).unwrap_or_default();
        self.core_awake = hello["awake"] == true;
        if let Some(version) = hello["version"].as_str()
            && version != env!("CARGO_PKG_VERSION")
        {
            self.push_toast(
                format!("Ringmaster core {version} is still running"),
                format!("This is {}: click to restart it", env!("CARGO_PKG_VERSION")),
                "blocked",
                None,
            );
            if let Some(t) = self.toasts.first_mut() {
                t.action = Some(Action::RestartCore);
            }
        }
        self.refresh_core_infos();
        let ours: Vec<String> = self
            .wins
            .values()
            .flat_map(|w| w.panes.values())
            .filter_map(|p| p.pty.core_id().map(String::from))
            .collect();
        let ours: Vec<&str> = ours.iter().map(String::as_str).collect();
        // Agents an earlier window left come back as tabs in their spaces.
        let agents: Vec<String> = daemon::leftover_agents(&self.core_infos, &ours)
            .into_iter()
            .map(|i| i.id.clone())
            .collect();
        for t in &agents {
            if let Err(e) = self.open_terminal_in_space(event_loop, t) {
                eprintln!("ring: reopen {t}: {e}");
            }
        }
        let ours: Vec<&str> = ours
            .iter()
            .copied()
            .chain(agents.iter().map(String::as_str))
            .collect();
        let left: Vec<(String, String)> = daemon::orphans(&self.core_infos, &ours)
            .into_iter()
            .map(|i| {
                (
                    i.id.clone(),
                    sidebar::short_place(i.where_.as_deref().unwrap_or(&i.cwd)),
                )
            })
            .collect();
        if left.is_empty() {
            return;
        }
        if no_activate() {
            // A sheet would bring Ringmaster to the front.
            self.push_toast(
                format!("{} shell(s) left from an earlier window", left.len()),
                "They are in BACKGROUND; stop them there.".into(),
                "blocked",
                None,
            );
            return;
        }
        let Some(w) = win_ref!(self) else { return };
        let ids: Vec<String> = left.iter().map(|(id, _)| id.clone()).collect();
        let what: Vec<String> = left
            .iter()
            .map(|(id, place)| format!("{id} ({place})"))
            .collect();
        let proxy = self.proxy.clone();
        os::confirm_sheet(
            &w.window,
            &format!(
                "{} shell(s) from an earlier Ringmaster window are still running",
                ids.len()
            ),
            &format!(
                "{}. Nothing runs in them. Stop them, or keep them in BACKGROUND.",
                what.join(", ")
            ),
            "Stop",
            move || {
                let _ = proxy.send_event(UserEvent::StopTerminals(ids.clone()));
            },
        );
    }

    /// The current space as a preset named `name`: its folder, and per tab
    /// its title, split direction and what runs in each pane (an agent's
    /// app, else the program in front, else a shell). Saved, and the space
    /// becomes that preset.
    /// `sessions`: agents come back with the conversation they have now.
    fn capture_space_preset(&self, name: &str, sessions: bool) -> Result<presets::Preset, String> {
        let w = win_ref!(self).ok_or("no window")?;
        let sid = w.book.current_space();
        if let Some(id) = w.book.space(sid).and_then(|s| s.asleep.as_ref()) {
            if !sessions {
                return Err("the space is asleep: wake it first".into());
            }
            let mut preset = archive::find_in(&archive::sleeping(), id)?.preset;
            preset.name = name.to_string();
            return Ok(preset);
        }
        let dir = w.space_cwd(sid).ok_or("this space has no folder")?;
        let home = dirs::home_dir().unwrap_or_default();
        let dir_text = match dir.strip_prefix(&home) {
            Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
            _ => dir.display().to_string(),
        };
        let mut tabs = Vec::new();
        for tid in w.book.tabs_of(sid) {
            let (layout, title) = if tid == w.book.current {
                (&w.layout, w.title_override.clone())
            } else {
                match w.book.parked().find(|(t, _)| *t == tid) {
                    Some((_, t)) => (&t.layout, t.title_override.clone()),
                    None => continue,
                }
            };
            let split = match layout.tree() {
                Tree::Split {
                    horizontal: false, ..
                } => "down",
                _ => "right",
            };
            let launches: Vec<presets::Launch> = layout
                .panes()
                .into_iter()
                .map(|id| {
                    let Some(p) = w.panes.get(&id) else {
                        return presets::Launch::default();
                    };
                    let mut launch = p.launch.clone();
                    if let Some(page) = &p.term.web {
                        launch.command = format!("{}{}", browser::COMMAND, page.url);
                    } else if let Some(c) = &p.term.chat {
                        let args = if sessions { c.again() } else { c.id().into() };
                        launch.command = format!("{CHAT_COMMAND}{args}");
                    } else if let Some(s) = p.status.as_ref()
                        && sessions
                        && !s.session.is_empty()
                    {
                        let id = pane_profile(p).unwrap_or_else(|| s.app.clone());
                        launch.command = terminal_command(&id, &s.app, &s.session);
                    }
                    if launch.command.is_empty() {
                        launch.command = p
                            .status
                            .as_ref()
                            .map(|s| s.app.clone())
                            .filter(|s| !s.is_empty())
                            // Its name alone doesn't bring a program back
                            // (`node server.js` is `node` here).
                            .or_else(|| {
                                let name = p.pty.running_program();
                                name.filter(|n| !sessions || agents::is_agent(n))
                            })
                            .unwrap_or_default();
                    }
                    if w.book.space(sid).is_some_and(|s| s.machine.is_none()) {
                        launch.cwd = Self::pane_cwd(p)
                            .map(|d| d.to_string_lossy().into_owned())
                            .or(launch.cwd);
                    }
                    launch
                })
                .collect();
            let panes = launches.iter().map(|p| p.command.clone()).collect();
            let (tree, floating) = presets::capture_layout(layout);
            tabs.push(presets::Tab {
                title,
                split: split.into(),
                panes,
                launches,
                layout: Some(tree),
                floating,
            });
        }
        let launch = presets::find(name).is_some_and(|p| p.open_on_launch);
        Ok(presets::Preset {
            name: name.to_string(),
            dir: dir_text,
            open_on_launch: launch,
            tabs,
            file: PathBuf::new(),
            machine: w.book.space(sid).and_then(|s| s.machine.clone()),
            env: w.book.space(sid).map(|s| s.env.clone()).unwrap_or_default(),
        })
    }

    fn save_space_preset(&mut self, name: &str) {
        let preset = match self.capture_space_preset(name, false) {
            Ok(p) => p,
            Err(e) => {
                self.error_toast("Couldn't save the preset", &e);
                return;
            }
        };
        let Some(sid) = win_ref!(self).map(|w| w.book.current_space()) else {
            return;
        };
        match presets::save(&preset) {
            Ok(file) => {
                if let Some(w) = win!(self)
                    && let Some(s) = w.book.space_mut(sid)
                {
                    s.preset = Some(name.to_string());
                    if s.name.is_none() {
                        s.name = Some(name.to_string());
                    }
                }
                self.palette_entries = palette::with_plugins();
                self.push_toast(
                    format!("Saved preset {name}"),
                    file.display().to_string(),
                    "done",
                    None,
                );
            }
            Err(e) => self.error_toast("Couldn't save the preset", &e),
        }
        self.redraw_all();
    }

    /// `ring do`: runs `action` in the window (and pane) showing terminal
    /// `t`, else in the frontmost regular window.
    fn do_action(&mut self, event_loop: &ActiveEventLoop, action: &str, t: Option<&str>) {
        let action = match Action::parse(action) {
            Ok(a) => a,
            Err(e) => {
                self.error_toast("ring do", &e);
                return;
            }
        };
        // A program doesn't turn on the microphone.
        if action == Action::ToggleDictation {
            return self.error_toast("ring do", "Only you can start dictation");
        }
        let pane = t.and_then(|t| {
            self.wins.iter().find_map(|(wid, w)| {
                w.panes
                    .iter()
                    .find(|(_, p)| p.pty.core_id() == Some(t))
                    .map(|(id, _)| (*wid, *id))
            })
        });
        // A tab an agent opens for its helper stays behind the one the
        // person looks at, whichever that is.
        let mut back = None;
        match pane {
            Some((wid, id)) => {
                self.active = Some(wid);
                if let (Action::OpenTerminal(_), Some(w)) = (&action, self.wins.get(&wid)) {
                    back = Some((wid, w.book.current, w.focused));
                }
                if let Some(w) = self.wins.get_mut(&wid)
                    && !w.layout.panes().contains(&id)
                    && let Some(tab) = w.tab_of_pane(id)
                {
                    // Only when it is in a hidden tab: show that tab.
                    w.show_tab(tab);
                }
                if let Some(w) = self.wins.get_mut(&wid)
                    && w.layout.panes().contains(&id)
                {
                    w.set_focus(id);
                }
            }
            None => {
                let front = self
                    .key_win
                    .filter(|id| Some(*id) != self.quick && self.wins.contains_key(id))
                    .or_else(|| self.regular_windows().next().map(|(id, _)| *id));
                self.active = front;
            }
        }
        self.perform(event_loop, &action);
        if let Some((wid, tab, focused)) = back
            && let Some(w) = self.wins.get_mut(&wid)
        {
            w.show_tab(tab);
            if w.layout.panes().contains(&focused) {
                w.set_focus(focused);
            }
        }
        self.redraw_all();
    }

    /// Opens presets with `open_on_launch` that aren't open yet (a
    /// restored session may have them). A fresh start's default tab goes
    /// when a preset took its place; a restored one keeps its current tab.
    fn open_launch_presets(&mut self, event_loop: &ActiveEventLoop, restored: bool) {
        let (list, broken) = presets::list();
        for (path, e) in broken {
            eprintln!("ring: space preset {}: {e}", path.display());
        }
        let launch: Vec<String> = list
            .into_iter()
            .filter(|p| p.open_on_launch)
            .map(|p| p.name)
            .collect();
        if launch.is_empty() {
            return;
        }
        let Some(start) = win_ref!(self).map(|w| (w.window.id(), w.book.current)) else {
            return;
        };
        let mut any = false;
        for name in &launch {
            let open = win_ref!(self).is_some_and(|w| {
                w.book
                    .spaces
                    .iter()
                    .any(|s| s.preset.as_deref() == Some(name))
            });
            if !open {
                any |= self.open_preset(event_loop, name);
            }
        }
        if !any {
            return;
        }
        if restored {
            if let Some(w) = self.wins.get_mut(&start.0) {
                w.show_tab(start.1);
            }
        } else {
            self.close_tab(event_loop, start.0, start.1, false, false);
        }
        self.redraw_all();
    }

    /// Shows the active window's space made from preset `name`, or makes
    /// it: its folder, tabs, splits and programs.
    fn open_preset(&mut self, event_loop: &ActiveEventLoop, name: &str) -> bool {
        let Some(preset) = presets::find(name) else {
            self.error_toast(
                "No such space preset",
                &format!("{name}: no {}/{name}.toml", presets::dir().display()),
            );
            return false;
        };
        if win_ref!(self).is_none() && !self.new_window(event_loop, true) {
            return false;
        }
        if let Some(w) = win!(self) {
            let there = w
                .book
                .spaces
                .iter()
                .find(|s| s.preset.as_deref() == Some(name))
                .map(|s| s.id);
            if let Some(t) = there.and_then(|sid| w.book.space_tab(sid)) {
                w.show_tab(t);
                self.redraw_all();
                return true;
            }
        }
        self.open_space_from(&preset, Some(name))
    }

    /// Opens a space as `preset` describes (folder, tabs, splits, what
    /// runs). `saved`: the preset's name when it is one on disk.
    fn create_workspace(
        &mut self,
        preset: presets::Preset,
        source: PathBuf,
        tree: Option<NewTree>,
        save: bool,
        why: Why,
    ) {
        let (branch, start, only, repos) = match tree {
            Some(t) => (Some(t.branch), t.start, t.only, t.repos),
            None => (None, None, Vec::new(), Vec::new()),
        };
        let Some(wid) = self.active else { return };
        if self.workspace_busy.contains(&wid) {
            self.error_toast(
                "Workspace is preparing",
                "Wait for the current workspace to finish.",
            );
            return;
        }
        let source = if branch.is_some() && repos.is_empty() {
            match worktree::toplevel(&source) {
                Ok(path) => path,
                Err(e) => {
                    self.error_toast("New worktree", &e);
                    return;
                }
            }
        } else {
            source
        };
        let mut setups = Vec::new();
        for at in std::iter::once(&PathBuf::new()).chain(&repos) {
            match projectsetup::load(&source.join(at)) {
                Ok(Some(config)) => setups.push(Setup {
                    at: at.clone(),
                    config,
                    prepared: false,
                    done: false,
                }),
                Ok(None) => {}
                Err(e) => {
                    self.error_toast("Project settings", &e);
                    return;
                }
            }
        }
        let parent = branch.as_ref().and_then(|_| {
            let w = win_ref!(self)?;
            let source_space = w
                .book
                .spaces
                .iter()
                .find(|s| s.dir.as_deref() == Some(source.as_path()));
            source_space
                .map(|s| s.parent.unwrap_or(s.id))
                .or_else(|| w.space_of_dir(&source))
        });
        let request = Box::new(WorkspaceCreation {
            preset,
            source,
            branch,
            start,
            only,
            save,
            parent,
            repos,
            setups,
            created: None,
            skipped: Vec::new(),
            why,
            draft: None,
        });
        let asking: Vec<&Setup> = request
            .setups
            .iter()
            .filter(|s| !s.config.is_empty())
            .collect();
        if !asking.is_empty() {
            let Some(w) = self.wins.get(&wid) else { return };
            let proxy = self.proxy.clone();
            let message = format!("Trust project settings in {}?", request.source.display());
            let of = |s: &&Setup| {
                let file = s.at.join("ringmaster.toml");
                format!("{} asks for:\n{}", file.display(), s.config.trust_summary())
            };
            let details = format!(
                "{}\nOnly continue if you trust this project.",
                asking.iter().map(of).collect::<Vec<_>>().join("\n\n")
            );
            os::confirm_required(
                &w.window,
                &message,
                &details,
                "Trust and Create",
                move || {
                    let _ = proxy.send_event(UserEvent::PrepareWorkspace(wid, request.clone()));
                },
            );
        } else {
            self.start_workspace(wid, request);
        }
    }

    fn start_workspace(&mut self, wid: WindowId, mut request: Box<WorkspaceCreation>) {
        if !self.wins.contains_key(&wid) || !self.workspace_busy.insert(wid) {
            return;
        }
        let root = worktree::expand(&self.user.config.worktree_dir);
        let proxy = self.proxy.clone();
        let shell = self.login_shell();
        let prefix = self.user.config.branch_prefix.clone();
        self.push_toast(
            "Preparing workspace".into(),
            request.preset.name.clone(),
            "working",
            None,
        );
        std::thread::spawn(move || {
            // A panic must still answer, or the window stays "preparing".
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let path = match &request.created {
                    Some(path) => path.clone(),
                    None => match &request.branch {
                        Some(branch) if !request.repos.is_empty() => {
                            let own = request.setups.iter().find(|s| s.at.as_os_str().is_empty());
                            let own = own.map(|s| s.config.clone()).unwrap_or_default();
                            taskfolder::make(&taskfolder::New {
                                from: &request.source,
                                branch,
                                root: &root,
                                start: request.start.as_deref(),
                                starts: &own.start_from,
                                repos: &request.repos,
                                skip: &[own.copy_files, own.shared_dirs].concat(),
                            })?
                        }
                        Some(none) if none.is_empty() => {
                            let name = branchname::stand_in(&request.source, &root, &prefix)?;
                            let (start, only) = (request.start.as_deref(), &request.only);
                            let source = &request.source;
                            let path = worktree::add_from(source, &name, &root, start, only)?;
                            branchname::mark(&path, &name);
                            request.preset.name = name.clone();
                            request.branch = Some(name);
                            path
                        }
                        Some(branch) => {
                            let (start, only) = (&request.start, &request.only);
                            check_out(&request.source, branch, &root, start, only, &request.why)?
                        }
                        None => request.source.clone(),
                    },
                };
                request.created = Some(path.clone());
                if let (Why::Work(w), Some(branch)) = (&request.why, &request.branch)
                    && let Some(n) = w.issue
                    && request.draft.is_none()
                {
                    pr::source::note(&path, branch, pr::source::Note::Issue, n);
                    let hub = pr::hub::of(&path);
                    let short = |_| pr::source::short_draft(hub.service(), n);
                    request.draft =
                        Some(hub.issue(n).map_or_else(short, |i| pr::source::draft(&i)));
                }
                let runs = |s: &Setup| {
                    s.config
                        .setup
                        .as_ref()
                        .is_some_and(|s| !s.trim().is_empty())
                };
                // Started from the Dock, the app's PATH lacks the user's
                // tools (npm, pnpm...): use the login shell's.
                let waiting = request.setups.iter().any(|s| runs(s) && !s.done);
                let login_path = match request.branch.is_some() && waiting {
                    true => agenttask::login_path(&shell),
                    false => None,
                };
                for s in &mut request.setups {
                    let (source, dest) = (request.source.join(&s.at), path.join(&s.at));
                    let of = |e: String| match s.at.as_os_str().is_empty() {
                        true => e,
                        false => format!("{}: {e}", s.at.display()),
                    };
                    if request.branch.is_some() {
                        if !s.prepared {
                            let skipped =
                                projectsetup::prepare(&source, &dest, &s.config).map_err(of)?;
                            let at = |f: String| s.at.join(f).display().to_string();
                            request.skipped.extend(skipped.into_iter().map(at));
                            s.prepared = true;
                        }
                        if !s.done {
                            let name = &request.preset.name;
                            let path = login_path.as_deref();
                            projectsetup::run_setup(&source, &dest, name, &s.config, path)
                                .map_err(of)?;
                            s.done = true;
                        }
                    }
                    // A repository's own variables are for its setup only.
                    if s.at.as_os_str().is_empty() {
                        request.preset.env.extend(s.config.env.clone());
                    }
                }
                Ok(path)
            }))
            .unwrap_or_else(|_| Err("workspace preparation stopped unexpectedly".to_string()));
            let _ = proxy.send_event(UserEvent::WorkspaceCreated(wid, request, result));
        });
    }

    fn open_space_from(&mut self, preset: &presets::Preset, saved: Option<&str>) -> bool {
        self.open_tabs_from(preset, saved, None)
    }

    /// The tabs of `preset`: in the space `into`, else in a new one.
    fn open_tabs_from(
        &mut self,
        preset: &presets::Preset,
        saved: Option<&str>,
        into: Option<workspace::SpaceId>,
    ) -> bool {
        let folder = preset.folder();
        if preset.machine.is_none() && !folder.is_dir() {
            self.error_toast(
                "Space preset",
                &format!("{} is not a folder", folder.display()),
            );
            return false;
        }
        let checked = toml::to_string(preset)
            .map_err(|e| e.to_string())
            .and_then(|text| presets::parse(&text, &preset.name));
        let preset = match checked {
            Ok(p) => p,
            Err(e) => {
                self.error_toast("Invalid preset", &e);
                return false;
            }
        };
        let Some(w) = win_ref!(self) else {
            return false;
        };
        let (cols, rows) = {
            let r = w.area();
            w.renderer.grid_size(r.w, r.h)
        };
        self.local_next = true;
        self.machine_next = preset.machine.clone();
        let staged = (|| -> Result<Vec<_>, String> {
            let mut staged = Vec::new();
            for tab in &preset.tabs {
                let launches: Vec<_> = if tab.launches.is_empty() {
                    tab.panes
                        .iter()
                        .map(|command| presets::Launch {
                            command: command.clone(),
                            ..Default::default()
                        })
                        .collect()
                } else {
                    tab.launches.clone()
                };
                let mut panes = Vec::new();
                for launch in &launches {
                    let mut env = preset.env.clone();
                    env.extend(launch.env.clone());
                    self.env_next = Some(env);
                    let cwd = if preset.machine.is_some() {
                        self.user.config.start_dir()
                    } else {
                        launch
                            .cwd
                            .as_deref()
                            .map(worktree::expand)
                            .unwrap_or_else(|| folder.clone())
                    };
                    self.chat_next = program_args(&launch.command);
                    let made = self.open_pane(cols, rows, cwd, None);
                    self.chat_next = None;
                    let (id, mut pane) = made?;
                    pane.launch.command = launch.command.clone();
                    panes.push((id, pane));
                }
                let ids: Vec<_> = panes.iter().map(|(id, _)| *id).collect();
                let layout = match &tab.layout {
                    Some(tree) => presets::restore_layout(tree, &tab.floating, &ids)?,
                    None => {
                        let mut layout = Layout::new(ids[0]);
                        let direction = if tab.split == "down" {
                            engine::layout::Direction::Down
                        } else {
                            engine::layout::Direction::Right
                        };
                        for pair in ids.windows(2) {
                            layout.split(pair[0], pair[1], direction);
                        }
                        layout.equalize();
                        layout
                    }
                };
                staged.push((tab.title.clone(), layout, panes, launches));
            }
            Ok(staged)
        })();
        self.local_next = false;
        self.machine_next = None;
        self.env_next = None;
        let staged = match staged {
            Ok(tabs) => tabs,
            Err(e) => {
                self.error_toast("Couldn't open the space", &e);
                return false;
            }
        };
        let (own, _) = profiles::load();
        let mut space = into;
        let mut first = None;
        let mut commands = Vec::new();
        let Some(w) = win!(self) else { return false };
        let ghost = w.empty.then_some(w.book.current);
        for (title, layout, panes, launches) in staged {
            let focused = panes[0].0;
            for ((id, pane), launch) in panes.into_iter().zip(launches) {
                // A chat or a browser runs already.
                if program_args(&launch.command).is_none() {
                    let line = match preset.machine {
                        Some(_) => launch.command,
                        None => profiles::shell_line(&own, &launch.command),
                    };
                    commands.push((id, line));
                }
                w.panes.insert(id, pane);
            }
            let state = TabState {
                layout,
                focused,
                zoomed: false,
                title_override: title,
            };
            let tid = if let Some(sid) = space {
                w.book.insert(sid, state)
            } else {
                let (sid, tid) = w.book.insert_space(Some(preset.name.clone()), state);
                let s = w.book.space_mut(sid).unwrap();
                s.dir = Some(folder.clone());
                s.machine = preset.machine.clone();
                s.env = preset.env.clone();
                s.preset = saved.map(str::to_string);
                space = Some(sid);
                tid
            };
            first.get_or_insert(tid);
        }
        if let Some(tid) = first {
            w.show_tab(tid);
        }
        if let Some(tid) = ghost {
            w.book.remove_parked(tid);
            w.empty = false;
        }
        for (id, command) in commands {
            self.type_into(id, &command);
        }
        self.redraw_all();
        first.is_some()
    }

    fn on_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            self.on_key_release(event);
            return;
        }
        // A new press: taken by Ringmaster (a binding, a menu, the palette...)
        // unless it reaches the program below; a taken key's release is
        // not sent either.
        self.taken_keys.insert(event.physical_key);
        self.restart_blink();
        self.log_key(event);
        if event.logical_key == Key::Named(winit::keyboard::NamedKey::Escape) && self.cancel_drag()
        {
            return;
        }
        if self.dictation_key(event) {
            return;
        }
        if self.popup_key(event_loop, event) {
            return;
        }
        if self.notice_key(event_loop, event) {
            return;
        }
        if self.cmd_form_key(event_loop, event) {
            return;
        }
        if self.form_key(event_loop, event) {
            return;
        }
        if self.palette_key(event_loop, event) {
            return;
        }
        if self.settings_key(event_loop, event) {
            return;
        }
        if self.files_key(event) {
            return;
        }
        if self.copy_mode_key(event) {
            return;
        }
        if self.pending_keys.is_empty() && self.key_tables.is_empty() && self.browser_key(event) {
            return;
        }
        if self.pending_keys.is_empty() && self.key_tables.is_empty() && self.chat_key(event) {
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
        // A program that asked for ⌘ keys (mode ?7502, or by name) gets
        // them, except the few Ringmaster keeps (quit, windows, tabs...).
        let to_program = win_ref!(self)
            .and_then(|w| w.panes.get(&w.focused))
            .is_some_and(|p| p.term.takes_key(mods, &candidates));
        let binding = if is_modifier_key(&event.logical_key) || to_program {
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
            if matches!(binding.action, Action::CloseSurface) && self.close_panel() {
                return;
            }
            let performed = self.perform(event_loop, &binding.action);
            let consumed = (performed || !binding.performable) && !binding.unconsumed;
            if consumed {
                return;
            }
        }
        if !to_program && self.search_key(event) {
            return;
        }

        // A chat took what it knows; the rest means nothing to it.
        if self.chat_focused().is_some() {
            return;
        }
        let hide_mouse = self.user.config.mouse_hide_while_typing;
        self.taken_keys.remove(&event.physical_key);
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

    /// Kitty keyboard flag 2: the program hears key releases too (not of
    /// keys whose press Ringmaster used).
    fn on_key_release(&mut self, event: &KeyEvent) {
        if self.taken_keys.remove(&event.physical_key) {
            return;
        }
        let wants = win_ref!(self)
            .and_then(|w| w.panes.get(&w.focused))
            .is_some_and(|p| p.term.kitty_flags() & input::kitty::REPORT_EVENTS != 0);
        if !wants {
            return;
        }
        let mods = input::mods_bits(self.modifiers);
        let key_plain = event.key_without_modifiers();
        let physical = input::physical_char(event.physical_key);
        let bytes = self.encode_key(event, &key_plain, physical, mods);
        if let Some(bytes) = bytes
            && let Some(w) = win!(self)
            && let Some(p) = w.panes.get_mut(&w.focused)
            && !p.read_only
        {
            p.pty.write(&bytes);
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
            action: match (event.state, event.repeat) {
                (ElementState::Released, _) => input::KeyAction::Release,
                (_, true) => input::KeyAction::Repeat,
                _ => input::KeyAction::Press,
            },
            location: event.location,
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
        let cmd = self.modifiers.super_key();
        let plain = !(cmd || self.modifiers.control_key());
        let edit = self.edit_key(event);
        let paste = cmd && input::physical_char(event.physical_key) == Some('v');
        let Some(w) = win!(self) else { return false };
        let Some(p) = w.panes.get_mut(&w.focused) else {
            return false;
        };
        let Some(search) = &mut p.search else {
            return false;
        };
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => p.search = None,
            // Enter / ↑: older matches; Shift+Enter / ↓: newer ones.
            Key::Named(NamedKey::Enter) => {
                p.next_match(!shift);
            }
            Key::Named(NamedKey::ArrowUp) => {
                p.next_match(true);
            }
            Key::Named(NamedKey::ArrowDown) => {
                p.next_match(false);
            }
            _ if paste => {
                let Some(t) = pbpaste() else { return true };
                let line = t.lines().next().unwrap_or("").to_string();
                search.edit(|f| f.insert(&line));
            }
            _ if edit.is_some() => {
                let e = edit.unwrap_or(palette::Edit::End);
                search.edit(|f| {
                    f.edit(e);
                });
            }
            _ => match event.text.as_deref() {
                Some(t) if plain && !t.chars().any(char::is_control) => {
                    search.edit(|f| f.insert(t));
                }
                // Tab and the like do nothing while searching.
                _ => return plain,
            },
        }
        w.window.request_redraw();
        true
    }

    /// Runs an Action. Returns false if it had nothing to do (used by
    /// `performable:` bindings).
    fn perform(&mut self, event_loop: &ActiveEventLoop, action: &Action) -> bool {
        if let Action::MenuItem(id) = action {
            self.on_menu(event_loop, &muda::MenuId::new(id.as_str()));
            return true;
        }
        match action {
            Action::ToggleDictation => return self.toggle_dictation(),
            // Whatever else is done ends it first.
            _ => self.settle_dictation(),
        }
        if let Some(done) = self.browser_action(action) {
            return done;
        }
        if let Some(done) = self.chat_action(action) {
            return done;
        }
        // Plugins may have been turned on or off since it was filled.
        if matches!(action, Action::ToggleCommandPalette) {
            self.palette_entries = palette::with_plugins();
        }
        // A new window/tab/space while an empty window exists (shown or
        // hidden by its red button) fills that window instead.
        if matches!(
            action,
            Action::NewWindow | Action::NewTab | Action::NewSpace
        ) && !win_ref!(self)
            .is_some_and(|w| !w.empty && !w.retired && Some(w.window.id()) != self.quick)
            && let Some(id) = self.empty_window_id()
        {
            self.active = Some(id);
            // The closed last window comes back with its spaces; a new
            // window is a new tab in it.
            if self.wins.get(&id).is_some_and(|w| w.retired) {
                self.show_retired(id);
                if matches!(action, Action::NewWindow) {
                    return self.perform(event_loop, &Action::NewTab);
                }
            }
        }
        // An empty window has no pane or tab to act on: things that make
        // one open a terminal (in a new space), window/app things work,
        // the rest do nothing.
        if win_ref!(self).is_some_and(|w| w.empty) {
            match action {
                Action::NewTab | Action::NewSplit(_) | Action::NewSpace | Action::NewWindow => {
                    let cwd = self.user.config.start_dir();
                    if let Err(e) = self.new_tab(cwd, None, true) {
                        self.error_toast("Couldn't start a terminal", &e);
                    }
                    return true;
                }
                Action::Quit
                | Action::CloseAllWindows
                | Action::ToggleCommandPalette
                | Action::Settings(_)
                | Action::KeybindHelp
                | Action::OpenConfig
                | Action::OpenAgents
                | Action::ImportSettings(_)
                | Action::ReloadConfig
                | Action::SetWindowTheme(_)
                | Action::CheckForUpdates
                | Action::InstallUpdate
                | Action::Crash
                | Action::ToggleSidebar
                | Action::ToggleTerminalMode
                | Action::GotoPicker
                | Action::ToggleQuickTerminal
                | Action::ToggleFullscreen
                | Action::ToggleMaximize
                | Action::ToggleBackgroundOpacity
                | Action::IncreaseFontSize(_)
                | Action::DecreaseFontSize(_)
                | Action::ResetFontSize
                | Action::AddMachine
                | Action::RemoveMachine(_)
                | Action::StopTerminal(_)
                | Action::PeekTerminal(_)
                | Action::OpenTerminal(_)
                | Action::GotoTerminal(_)
                | Action::Resources(_)
                | Action::Schedules
                | Action::NewSchedule
                | Action::ReviewChanges(_)
                | Action::PullRequest(_)
                | Action::CleanWorktrees
                | Action::ChatHistory
                | Action::Spending
                | Action::Extensions(_)
                | Action::Helpers(_)
                | Action::OpenPort(_)
                | Action::OpenBrowser(_)
                | Action::OpenLink(_)
                | Action::KeepAwake(_)
                | Action::StopBackground
                | Action::StartAgent(_)
                | Action::StartChat(_)
                | Action::AgentTerminal(_)
                | Action::EditFile(_)
                | Action::ResetSettings
                | Action::RunCommand(_)
                | Action::NewCommand
                | Action::EditCommand(_)
                | Action::DeleteCommand(_)
                | Action::StartTemplate(_)
                | Action::OpenSpace(_)
                | Action::RestartCore
                | Action::InstallCli
                | Action::ConnectAgent(_)
                | Action::NewMenu
                | Action::ShowWelcome
                | Action::ShowWhatsNew
                | Action::SpaceMenu
                | Action::NewSpaceDialog
                | Action::NewWorktree
                | Action::WorkspaceFrom(_)
                | Action::ArchivedSpaces
                | Action::RestoreArchive(_)
                | Action::RetryWorkspaceSetup
                | Action::Plugin(_) => {}
                Action::CloseWindow | Action::CloseTab(_) | Action::CloseSurface => {
                    // The red button on an empty window: hide it; the Dock
                    // icon or a new terminal brings it back.
                    if let Some(w) = win_ref!(self) {
                        w.window.set_visible(false);
                    }
                    return true;
                }
                _ => return false,
            }
        }
        // A space with no terminals: a split is a first terminal, closing
        // it (Cmd+W) closes the space.
        if win_ref!(self).is_some_and(|w| w.shown_ghost()) {
            match action {
                Action::NewSplit(_) => return self.perform(event_loop, &Action::NewTab),
                Action::CloseSurface | Action::CloseTab(_) => {
                    return self.perform(event_loop, &Action::CloseSpace);
                }
                _ => {}
            }
        }
        if !self.confirmed && self.user.config.confirm_close {
            let running = self.running_for(action);
            if !running.is_empty() {
                self.ask_confirm_close(action.clone(), &running);
                return true;
            }
        }
        // Layout actions are about the tab, not a peeked terminal: the
        // peek ends first.
        if matches!(
            action,
            Action::NewSplit(_)
                | Action::GotoSplit(_)
                | Action::ResizeSplit(..)
                | Action::EqualizeSplits
                | Action::SwapSplit(_)
                | Action::ToggleSplitZoom
                | Action::ToggleFloatingPane
                | Action::MoveTab(_)
                | Action::MoveTabToNewWindow
        ) && let Some(w) = win!(self)
        {
            w.close_peek();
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
            Action::SetWindowTheme(theme) => {
                self.window_theme = theme.map(|t| match t {
                    engine::action::WindowTheme::Light => winit::window::Theme::Light,
                    engine::action::WindowTheme::Dark => winit::window::Theme::Dark,
                });
                for w in self.wins.values() {
                    w.window.set_theme(self.window_theme);
                }
                return true;
            }
            Action::CheckForUpdates => {
                self.check_updates(true);
                return true;
            }
            Action::InstallUpdate => {
                self.install_update();
                return true;
            }
            Action::Crash => panic!("crash action"),
            Action::NewWindow => return self.new_window(event_loop, false),
            // A terminal in a space that sleeps: its own come back.
            Action::NewTab if win_ref!(self).is_some_and(|w| w.asleep() && w.shown_ghost()) => {
                self.wake_space();
                return true;
            }
            Action::NewTab | Action::NewSpace => {
                if win_ref!(self).is_none() || self.active == self.quick {
                    // No window (or the quick terminal): a new window.
                    return self.new_window(event_loop, true);
                }
                let cwd = self.inherited_cwd(self.user.config.tab_inherit_cwd);
                let space = matches!(action, Action::NewSpace);
                if let Err(e) = self.new_tab(cwd, None, space) {
                    eprintln!("ring: new tab: {e}");
                    return false;
                }
                // A new space is named by the user right away (its folder's
                // name is offered; Esc keeps it).
                if space {
                    self.ask_space_name_as("Name the new space");
                }
                self.redraw_all();
                return true;
            }
            Action::GotoTab(t) => return self.goto_tab(*t),
            Action::NewWorktree => {
                if win_ref!(self)
                    .and_then(|w| w.book.space(w.book.current_space()))
                    .is_some_and(|s| s.machine.is_some())
                {
                    self.error_toast("New worktree", "Choose a local project. Worktree management over SSH is not supported yet.");
                    return false;
                }
                self.open_space_form();
                if let Some(w) = win!(self) {
                    if let Some(f) = &mut w.space_form {
                        f.worktree = true;
                        f.focus = spaceform::Field::Branch;
                        f.refresh_refs();
                    }
                    w.window.request_redraw();
                }
                return true;
            }
            Action::OpenWorktree => return self.pick_worktree(),
            Action::StopTerminal(t) => {
                self.stop_terminals(std::slice::from_ref(t));
                return true;
            }
            // A terminal has one pane: a second one would never change.
            Action::OpenTerminal(t) if self.pane_of_terminal(t).is_some() => return true,
            Action::OpenTerminal(t) => {
                self.refresh_core_infos();
                // In the space the action runs in (`ring do --t <agent>`),
                // without taking the user away from the tab they look at.
                let shown = win_ref!(self).map(|w| w.book.current);
                let cwd = self
                    .core_infos
                    .iter()
                    .find(|i| i.id == *t)
                    .map(|i| PathBuf::from(&i.cwd))
                    .unwrap_or_else(|| self.user.config.start_dir());
                match self.new_tab(cwd, Some(t.clone()), false) {
                    Ok(_) => {
                        if let (Some(tab), Some(w)) = (shown, win!(self)) {
                            w.show_tab(tab);
                        }
                    }
                    Err(e) => self.error_toast("Couldn't show the helper", &e),
                }
                self.on_core_event(&serde_json::Value::Null);
                return true;
            }
            Action::GotoTerminal(t) => {
                self.goto_terminal(event_loop, t);
                return true;
            }
            Action::Schedules | Action::NewSchedule => {
                self.schedules(*action == Action::NewSchedule);
                return true;
            }
            Action::Settings(at) if at == tools::SETTINGS => {
                self.customize_tools();
                return true;
            }
            Action::Spending => {
                self.spending();
                return true;
            }
            Action::Extensions(tab) => {
                self.extensions(*tab);
                return true;
            }
            Action::Helpers(at) => {
                self.helpers(at.as_deref());
                return true;
            }
            Action::Resources(ports) => {
                self.resources(*ports);
                return true;
            }
            Action::OpenIn(app) => {
                self.open_in(app);
                return true;
            }
            Action::OpenLink(link) => {
                open_outside(link);
                return true;
            }
            Action::OpenPort(port) => {
                self.open_port(*port);
                return true;
            }
            Action::DictationLanguage(code) => {
                self.dictation_language(code);
                return true;
            }
            Action::KeepAwake(mode) => {
                self.keep_awake(mode);
                return true;
            }
            Action::PeekTerminal(t) => {
                if let Err(e) = self.peek_terminal(t) {
                    self.error_toast("Couldn't show the terminal", &e);
                }
                self.on_core_event(&serde_json::Value::Null);
                return true;
            }
            Action::OpenSpace(name) => return self.open_preset(event_loop, name),
            Action::SaveSpacePreset => {
                let Some(w) = win!(self) else { return false };
                if w.empty {
                    return false;
                }
                let sid = w.book.current_space();
                let current = w
                    .book
                    .space(sid)
                    .and_then(|s| s.preset.clone().or_else(|| s.name.clone()))
                    .unwrap_or_else(|| w.space_label(sid));
                w.popup = None;
                w.palette = Some(palette::Palette::asking(
                    "Save this space as preset (name)".into(),
                    current,
                    palette::Answer::PresetName,
                ));
                w.window.request_redraw();
                return true;
            }
            Action::TogglePresetLaunch(name) => {
                let on = presets::find(name).is_some_and(|p| p.open_on_launch);
                match presets::set_open_on_launch(name, !on) {
                    Ok(()) => self.push_toast(
                        format!(
                            "{name}: {}",
                            if on {
                                "won't open on launch"
                            } else {
                                "opens on launch"
                            }
                        ),
                        String::new(),
                        "done",
                        None,
                    ),
                    Err(e) => self.error_toast("Couldn't change the preset", &e),
                }
                return true;
            }
            Action::DeleteSpacePreset(name) => {
                if !self.confirmed {
                    let Some(w) = win_ref!(self) else {
                        return false;
                    };
                    let (wid, proxy, action) = (w.window.id(), self.proxy.clone(), action.clone());
                    os::confirm_sheet(
                        &w.window,
                        &format!("Delete the saved space \u{201c}{name}\u{201d}?"),
                        "Only the saved layout goes (its file in ~/.config/ringmaster/spaces). The folder and any open space stay.",
                        "Delete",
                        move || {
                            let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action.clone()));
                        },
                    );
                    return true;
                }
                match presets::delete(name) {
                    Ok(()) => {
                        // The open space stays; it is just no preset now.
                        for w in self.wins.values_mut() {
                            for s in w.book.spaces.iter_mut() {
                                if s.preset.as_deref() == Some(name.as_str()) {
                                    s.preset = None;
                                }
                            }
                        }
                        self.palette_entries = palette::with_plugins();
                        self.push_toast(
                            format!("Deleted preset {name}"),
                            String::new(),
                            "done",
                            None,
                        );
                    }
                    Err(e) => self.error_toast("Couldn't delete the preset", &e),
                }
                return true;
            }
            Action::ConnectAgent(agent) => {
                if !self.confirmed {
                    let Some(w) = win_ref!(self) else {
                        return false;
                    };
                    let (wid, proxy, action) = (w.window.id(), self.proxy.clone(), action.clone());
                    let (title, text) = match agent.as_str() {
                        "codex" => (
                            "Connect Codex to Ringmaster?".to_string(),
                            format!(
                                "Adds Ringmaster's hooks (agent status) to {}. Codex asks you to trust them once in its next session; your own hooks stay.",
                                daemon::integration::codex_dir()
                                    .join("hooks.json")
                                    .display()
                            ),
                        ),
                        "antigravity" | "agy" => (
                            "Connect Antigravity to Ringmaster?".to_string(),
                            format!(
                                "Adds a \"ringmaster\" entry (agent status) to {}; your own hooks stay.",
                                daemon::integration::antigravity_dir()
                                    .join("hooks.json")
                                    .display()
                            ),
                        ),
                        _ => (
                            "Connect Claude Code to Ringmaster?".to_string(),
                            format!(
                                "Adds Ringmaster's hooks (agent status) and status line (plan limits) to {}. Your own status line keeps working; the file is backed up once.",
                                daemon::integration::claude_dir()
                                    .join("settings.json")
                                    .display()
                            ),
                        ),
                    };
                    os::confirm_sheet(&w.window, &title, &text, "Connect", move || {
                        let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action.clone()));
                    });
                    return true;
                }
                let name = agents::display_name(match agent.as_str() {
                    "antigravity" => "agy",
                    a => a,
                });
                match daemon::integration::install(agent) {
                    Ok(_) if agent == "claude" => self.push_toast(
                        "Claude Code is connected".into(),
                        "Its limits show after its next answer".into(),
                        "done",
                        None,
                    ),
                    Ok(_) => self.push_toast(
                        format!("{name} is connected"),
                        "New sessions report their state".into(),
                        "done",
                        None,
                    ),
                    Err(e) => self.error_toast(&format!("Couldn't connect {name}"), &e),
                }
                return true;
            }
            Action::NewSpaceDialog => {
                self.open_space_form();
                return true;
            }
            Action::RetryWorkspaceSetup => {
                if let Some((wid, request)) = self.active.and_then(|wid| {
                    self.workspace_retry
                        .remove(&wid)
                        .map(|request| (wid, request))
                }) {
                    self.start_workspace(wid, request);
                } else {
                    self.error_toast("Workspace setup", "There is no failed setup to retry.");
                }
                return true;
            }
            Action::ProjectSearch(text) => {
                self.project_search(*text);
                return true;
            }
            Action::AgentFeed(view) => {
                self.show_feed(*view);
                return true;
            }
            Action::FindRepositories => {
                self.find_repositories();
                return true;
            }
            Action::WorkspaceNote => {
                self.workspace_checkpoint(false);
                return true;
            }
            Action::WorkspaceStatus => {
                self.workspace_checkpoint(true);
                return true;
            }
            Action::SetWorkspaceStatus(sid, status) => {
                self.write_checkpoint(*sid, Some(status), None);
                return true;
            }
            Action::JumpSpace => {
                self.jump_workspace();
                return true;
            }
            Action::GitReview(review) => {
                self.git_view(*review, None);
                return true;
            }
            Action::GitSync(action) => {
                self.confirm_git_sync(*action);
                return true;
            }
            Action::GitCommit => {
                self.ask_git_commit();
                return true;
            }
            Action::DraftCommit => {
                self.draft_commit();
                return true;
            }
            Action::ReviewChanges(options) => {
                self.review_changes(options);
                return true;
            }
            Action::PullRequest(number) => {
                self.pull_request(number);
                return true;
            }
            Action::WorkspaceFrom(what) => return self.workspace_from(what),
            Action::ForkAgent(pane) => {
                self.fork_agent(*pane);
                return true;
            }
            Action::HandOff(pane, to) => {
                self.hand_off(*pane, to.as_deref());
                return true;
            }
            Action::GoOnWith(pane, to) => {
                self.go_on_with(*pane, to);
                return true;
            }
            Action::SendToAgent(to, piece) => {
                self.send_to_agent(to.as_deref(), piece.as_deref().cloned());
                return true;
            }
            Action::MoveSpacePicker => {
                self.move_space_picker();
                return true;
            }
            Action::MoveSpaceToWindow(ns) => {
                self.move_space_to_window(event_loop, *ns);
                return true;
            }
            Action::CopyLastOutput => {
                let out = win_ref!(self)
                    .and_then(|w| w.panes.get(&w.focused))
                    .map(|p| p.term.last_output());
                match out {
                    Some(Some(text)) => {
                        let lines = text.lines().count();
                        pbcopy(&text);
                        let what = if lines == 1 {
                            "1 line".to_string()
                        } else {
                            format!("{lines} lines")
                        };
                        self.push_toast("Output copied".into(), what, "done", None);
                    }
                    Some(None) => self.error_toast(
                        "Copy Last Command Output",
                        "No finished command output here (needs shell integration)",
                    ),
                    None => {}
                }
                return true;
            }
            Action::MoveToSpace(pane) => {
                self.move_to_space_picker(*pane);
                return true;
            }
            Action::MoveTo(pane, ns, sid) => {
                self.move_to(*pane, *ns, *sid);
                return true;
            }
            Action::MoveToNewSpace(pane) => {
                self.move_to_new_space(*pane);
                return true;
            }
            Action::ToggleSpaceMute => {
                let Some(w) = win!(self) else { return true };
                let sid = w.book.current_space();
                let label = w.space_label(sid);
                let Some(space) = w.book.space_mut(sid) else {
                    return true;
                };
                space.muted = !space.muted;
                let muted = space.muted;
                w.window.request_redraw();
                let title = if muted {
                    "Notifications muted"
                } else {
                    "Notifications on"
                };
                self.push_toast(title.into(), label, "done", None);
                return true;
            }
            Action::ToggleSpacePin => {
                self.toggle_space_pin();
                return true;
            }
            Action::ToggleSpaceSleep => {
                match win_ref!(self).is_some_and(Win::asleep) {
                    true => self.wake_space(),
                    false => self.sleep_space(event_loop),
                }
                return true;
            }
            Action::ReviewConflicts => {
                self.review_conflicts(None);
                return true;
            }
            Action::ResolveConflicts(agent) => {
                self.resolve_conflicts(agent.as_deref());
                return true;
            }
            Action::ArchiveSpace => {
                self.ask_archive_space();
                return true;
            }
            Action::ArchivedSpaces => {
                self.show_archived_spaces(None);
                return true;
            }
            Action::RestoreArchive(id) => {
                self.restore_archived_space(id);
                return true;
            }
            Action::NewMenu => {
                self.show_new_menu(false);
                return true;
            }
            Action::ShowWelcome => {
                self.show_notice(notice::welcome());
                return true;
            }
            Action::ShowWhatsNew => {
                match notice::whats_new_now() {
                    Some(n) => self.show_notice(n),
                    None => self.push_toast(
                        "What's New".into(),
                        format!("Nothing listed for {}.", env!("CARGO_PKG_VERSION")),
                        "done",
                        None,
                    ),
                }
                return true;
            }
            Action::SpaceMenu => {
                self.show_space_menu(false);
                return true;
            }
            Action::InstallCli => {
                let link = dirs::home_dir().unwrap_or_default().join(".local/bin/ring");
                let result = std::env::current_exe()
                    .map_err(|e| e.to_string())
                    .and_then(|exe| daemon::integration::link_cli(&link, &exe));
                match result {
                    Ok(msg) => self.push_toast(
                        "ring command installed".into(),
                        format!("{msg}. ~/.local/bin must be on PATH."),
                        "done",
                        None,
                    ),
                    Err(e) => self.error_toast("Couldn't install ring", &e),
                }
                return true;
            }
            Action::RestartCore => {
                if !self.confirmed {
                    let n = self.core_infos.len();
                    let Some(w) = win_ref!(self) else {
                        return false;
                    };
                    let (wid, proxy) = (w.window.id(), self.proxy.clone());
                    os::confirm_sheet(
                        &w.window,
                        "Restart the Ringmaster core?",
                        &format!(
                            "Its {n} terminal(s) end, programs in them too. A new terminal opens with the current version."
                        ),
                        "Restart",
                        move || {
                            let _ =
                                proxy.send_event(UserEvent::ConfirmClose(wid, Action::RestartCore));
                        },
                    );
                    return true;
                }
                let Some(client) = self.core.clone() else {
                    // No core yet: the next terminal starts the current one.
                    return false;
                };
                self.restart_after_core = true;
                let _ = client.call(daemon::proto::Op::Stop);
                return true;
            }
            Action::StartAgent(cmd) | Action::AgentTerminal(cmd) => {
                if matches!(action, Action::StartAgent(_)) && self.opens_as_chat(cmd) {
                    self.start_chat(cmd);
                    return true;
                }
                let cwd = if win_ref!(self).is_some_and(|w| !w.empty) {
                    self.inherited_cwd(self.user.config.tab_inherit_cwd)
                } else {
                    self.user.config.start_dir()
                };
                self.agent_terminal(cmd, cwd, false);
                return true;
            }
            Action::StartChat(args) => {
                self.start_chat(args);
                return true;
            }
            Action::ToggleChat => return self.toggle_chat(),
            Action::ChatHistory => {
                self.chat_history();
                return true;
            }
            Action::EditFile(path) => {
                self.open_editor(path);
                return true;
            }
            Action::ImportSettings(from) => return self.import_settings(*from),
            Action::ResetSettings => {
                if !self.confirmed {
                    let (Some(wid), Some(w)) = (self.active, win_ref!(self)) else {
                        return false;
                    };
                    let proxy = self.proxy.clone();
                    os::confirm_sheet(
                        &w.window,
                        "Reset every setting to its default?",
                        "Theme, font, layout, cursor, agents and terminal options go back to how Ringmaster ships. Quick commands, spaces, machines and keybinds stay.",
                        "Reset",
                        move || {
                            let _ = proxy
                                .send_event(UserEvent::ConfirmClose(wid, Action::ResetSettings));
                        },
                    );
                    return true;
                }
                if let Err(e) = settings::reset() {
                    self.error_toast("Couldn't reset settings", &e);
                    return false;
                }
                self.reload_config();
                self.push_toast(
                    "Settings reset".into(),
                    "Every option is back to its default.".into(),
                    "done",
                    None,
                );
                self.redraw_all();
                return true;
            }
            Action::RunCommand(name) => {
                let commands = quickcmd::load();
                let Some(c) = quickcmd::find(&commands, name).cloned() else {
                    self.error_toast("No such quick command", name);
                    return false;
                };
                if let Err(e) = self.run_quick_command(&c) {
                    self.error_toast(&format!("Couldn't run {}", c.name), &e);
                }
                self.redraw_all();
                return true;
            }
            Action::NewCommand => {
                self.open_command_form(quickcmd::CommandForm::new());
                return true;
            }
            Action::EditCommand(name) => {
                let commands = quickcmd::load();
                let Some(c) = quickcmd::find(&commands, name) else {
                    self.error_toast("No such quick command", name);
                    return false;
                };
                let form = quickcmd::CommandForm::edit(c);
                self.open_command_form(form);
                return true;
            }
            Action::DeleteCommand(name) => {
                if !self.confirmed {
                    let Some(w) = win_ref!(self) else {
                        return false;
                    };
                    let (wid, proxy, action) = (w.window.id(), self.proxy.clone(), action.clone());
                    os::confirm_sheet(
                        &w.window,
                        &format!("Delete the quick command \u{201c}{name}\u{201d}?"),
                        "It goes from ~/.config/ringmaster/commands.toml, with its hotkey.",
                        "Delete",
                        move || {
                            let _ = proxy.send_event(UserEvent::ConfirmClose(wid, action.clone()));
                        },
                    );
                    return true;
                }
                let mut commands = quickcmd::load();
                let before = commands.len();
                commands.retain(|c| &c.name != name);
                if commands.len() == before {
                    return false;
                }
                if self.save_commands(&commands) {
                    self.push_toast(format!("Deleted {name}"), String::new(), "done", None);
                    if let Some(w) = win_ref!(self)
                        && w.cmd_form.as_ref().and_then(|f| f.editing.as_ref()) == Some(name)
                    {
                        self.close_command_form();
                    }
                }
                self.redraw_all();
                return true;
            }
            Action::StartTemplate(name) => {
                if let Err(e) = self.start_template(name) {
                    self.error_toast("Couldn't start the template", &e);
                }
                self.redraw_all();
                return true;
            }
            Action::StopBackground => {
                let all: Vec<String> = self.background_ids();
                if all.is_empty() {
                    return false;
                }
                if !self.confirmed {
                    let names: Vec<String> = self
                        .core_infos
                        .iter()
                        .filter(|i| all.contains(&i.id))
                        .map(|i| format!("{} {}", i.id, i.command))
                        .collect();
                    self.ask_confirm_close(Action::StopBackground, &names);
                    return true;
                }
                self.stop_terminals(&all);
                return true;
            }
            Action::AddMachine => {
                let places = machines::read_hosts()
                    .into_iter()
                    .filter(|h| !self.user.config.machines.contains(h))
                    .map(|h| palette::Place {
                        tab: None,
                        title: format!("⇄ {h}"),
                        detail: "~/.ssh/config".into(),
                        to: sidebar::Click::Machine(h),
                        icon: None,
                    })
                    .collect();
                let Some(w) = win!(self) else { return false };
                let mut pal = palette::Palette::goto(places);
                pal.typed = Some(|t| sidebar::Click::Machine(t.to_string()));
                w.popup = None;
                w.palette = Some(pal);
                w.window.request_redraw();
                return true;
            }
            Action::RemoveMachine(target) => {
                let mut list = self.user.config.machines.clone();
                list.retain(|m| m != target);
                if let Err(e) = settings::save("machines", &machines::toml_list(&list)) {
                    self.error_toast("Couldn't save machines", &e);
                    return false;
                }
                self.reload_config();
                self.redraw_all();
                return true;
            }
            Action::DeleteWorktree => return self.ask_delete_worktree(),
            Action::CleanWorktrees => {
                self.clean_worktrees();
                return true;
            }
            Action::CleanWorktreesAt(what) => {
                self.show_cleaned(what);
                return true;
            }
            Action::OpenFolder(path) => {
                self.show_folder_space(PathBuf::from(path));
                return true;
            }
            Action::FolderGone(path) => {
                let path = PathBuf::from(path);
                // Only what isn't there any more: this is no way to end
                // somebody's terminals.
                if !path.exists() {
                    self.close_folder(event_loop, &path);
                }
                return true;
            }
            Action::CloseSpace => {
                let Some(wid) = self.active else { return false };
                let Some(sid) = win_ref!(self).map(|w| w.book.current_space()) else {
                    return false;
                };
                if !self.confirmed && self.ask_close_asleep() {
                    return true;
                }
                self.close_space(event_loop, wid, sid, true);
                return true;
            }
            Action::MoveTabToNewWindow => return self.move_tab_to_new_window(event_loop),
            // The tab overview is the Go To picker.
            Action::ToggleTabOverview => return self.perform(event_loop, &Action::GotoPicker),
            Action::GotoSpace(t) => return self.goto_space(*t),
            Action::MoveSpace(delta) => {
                let Some(w) = win!(self) else { return false };
                let sid = w.book.current_space();
                let moved = w.book.move_space(sid, *delta);
                self.redraw_all();
                return moved;
            }
            Action::GotoAgent(delta) => return self.goto_agent(*delta),
            Action::CloseTab(mode) => {
                let Some(wid) = self.active else { return false };
                let doomed = self.doomed_tabs(*mode);
                let any = !doomed.is_empty();
                for t in doomed {
                    self.close_tab(event_loop, wid, t, true, true);
                }
                return any;
            }
            Action::CloseWindow => {
                let Some(active) = self.active else {
                    return false;
                };
                self.close_window_undoable(event_loop, active);
                return true;
            }
            Action::CloseAllWindows => {
                // Each window closes; the last keeps every space (hidden).
                let mut ids: Vec<WindowId> = self.regular_windows().map(|(id, _)| *id).collect();
                ids.sort_by_key(|id| self.wins[id].ns_id);
                for id in ids {
                    self.close_window(event_loop, id);
                }
                return true;
            }
            Action::Quit => {
                let saving = matches!(action, Action::Quit)
                    && session::enabled(&self.user.config.window_save_state);
                if saving {
                    self.keep_drafts(Instant::now(), true);
                    // Quitting leaves core terminals running; relaunching
                    // reattaches them. Without a saved session nothing
                    // would, so they end with the window like local shells.
                    // Only what the session brings back: closed panes,
                    // tabs and windows waiting for Undo end now (kept, they
                    // would run on with no window or space).
                    for (_, w) in self
                        .open_windows()
                        .filter(|(id, _)| Some(**id) != self.quick)
                    {
                        w.panes.values().for_each(|p| p.pty.keep());
                    }
                }
                if saving {
                    session::clear_history();
                    if let Err(e) = session::save(&self.session()) {
                        eprintln!("ring: saving windows: {e}");
                    }
                } else {
                    session::forget();
                }
                self.sync_projects(true);
                self.wins.clear();
                event_loop.exit();
                return true;
            }
            Action::GotoWindow(delta) => {
                let mut ids: Vec<WindowId> = self.open_windows().map(|(id, _)| *id).collect();
                ids.sort_by_key(|id| self.wins[id].ns_id);
                let groups: Vec<(Vec<WindowId>, WindowId)> =
                    ids.into_iter().map(|id| (vec![id], id)).collect();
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
            Action::PluginPane(name) => return self.open_plugin_pane(name),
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
                self.go_to();
                return true;
            }
            Action::ToggleSidebar => {
                let quick = self.quick;
                let cols = self.user.config.sidebar_width.max(10) as usize;
                // In terminal mode the sidebar key brings the interface
                // back, with the sidebar.
                let bare = self
                    .open_windows()
                    .any(|(id, w)| Some(*id) != quick && w.bare);
                let show = bare
                    || !self.open_windows().any(|(id, w)| {
                        Some(*id) != quick
                            && w.sidebar_cols > 0
                            && w.side_slide.is_none_or(|(_, opening)| opening)
                    });
                if bare {
                    self.set_terminal_mode(false);
                }
                for (id, w) in self.wins.iter_mut() {
                    if Some(*id) != quick {
                        w.slide_sidebar(show, cols);
                    }
                }
                self.remember_sidebar(show);
                if show {
                    self.refresh_core_infos();
                }
                return true;
            }
            Action::ToggleTerminalMode => {
                let quick = self.quick;
                let on = !self
                    .open_windows()
                    .any(|(id, w)| Some(*id) != quick && w.bare);
                self.set_terminal_mode(on);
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
                let glass = self.glass_wanted();
                for w in self.wins.values() {
                    set_window_look(
                        &w.window,
                        &self.user.config,
                        &self.user.theme,
                        self.opaque_override,
                        glass,
                    );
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
            Action::ToggleFloatingPane => {
                let id = w.focused;
                let done = if w.layout.is_floating(id) {
                    // Back beside the tile under its middle.
                    let area = w.area();
                    let near = w
                        .layout
                        .rects(area)
                        .into_iter()
                        .find(|(p, _)| *p == id)
                        .and_then(|(_, r)| {
                            let (cx, cy) = ((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64);
                            w.layout
                                .tiled_rects(area)
                                .into_iter()
                                .find(|(_, t)| t.contains(cx, cy))
                                .map(|(p, _)| p)
                        });
                    w.layout.sink(id, near)
                } else {
                    w.layout.float(id)
                };
                if done {
                    w.zoomed = false;
                    w.relayout();
                }
                done
            }
            Action::MoveTab(delta) => {
                let moved = w.book.move_current(*delta);
                w.window.request_redraw();
                moved
            }
            // Ringmaster's tabs live inside the window: not yet movable out.
            Action::ToggleMaximize => {
                os::toggle_zoom(&w.window);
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
                os::toggle_app_hidden();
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
            Action::OpenAgents => {
                let path = profiles::path();
                let made = match path.exists() {
                    true => Ok(()),
                    false => config::ensure_starter_files()
                        .and_then(|_| std::fs::write(&path, profiles::STARTER)),
                };
                match made.and_then(|()| open_text_command().arg(&path).spawn()) {
                    Ok(_) => true,
                    Err(e) => {
                        self.error_toast("Couldn't open agents.toml", &e.to_string());
                        false
                    }
                }
            }
            Action::OpenConfig => match config::ensure_starter_files() {
                Ok(path) => open_text_command().arg(path).spawn().is_ok(),
                Err(e) => {
                    eprintln!("ring: open config: {e}");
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
            Action::Ignore | Action::MenuItem(_) => true,
            Action::Unbind => false,
            Action::LinuxOnly(_) => false,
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
                // "next" walks up into older output, like Ghostty.
                let moved = p.next_match(*next);
                w.window.request_redraw();
                moved
            }
            Action::Inspector(show) => {
                w.inspector = show.unwrap_or(!w.inspector);
                w.window.request_redraw();
                true
            }
            Action::TogglePanel(which) => {
                let kind = if which == "files" {
                    panels::Kind::Files
                } else {
                    panels::Kind::Changes
                };
                let slot = w.panel_slot(kind);
                *slot = match slot {
                    Some(_) => None,
                    None => Some(PanelView::default()),
                };
                let open = slot.is_some();
                w.refresh_panels();
                w.relayout();
                w.window.request_redraw();
                // Kept for new windows and the next launch.
                self.ui.set_open(panel_block(kind), open);
                self.save_ui();
                true
            }
            Action::Settings(section) => {
                w.shortcuts = shortcuts::Page::default();
                w.settings = match (w.settings, settings::section_at(section)) {
                    (_, Some(at)) => Some((at, 0)),
                    (Some(_), None) => None,
                    (None, None) => Some((0, 0)),
                };
                // Settings covers the window: no menu or palette over it.
                w.palette = None;
                w.popup = None;
                w.window.request_redraw();
                true
            }
            Action::KeybindHelp => {
                let names: HashMap<String, String> = self
                    .palette_entries
                    .iter()
                    .map(|(t, a)| (format!("{a:?}"), t.clone()))
                    .collect();
                let list: Vec<(String, String, Action)> = self
                    .user
                    .keybinds
                    .entries()
                    .into_iter()
                    .filter_map(|(keys, text)| {
                        let action = Action::parse(&text).ok()?;
                        let title = names
                            .get(&format!("{action:?}"))
                            .cloned()
                            .unwrap_or_else(|| palette::readable(&text));
                        Some((keys, title, action))
                    })
                    .collect();
                w.popup = None;
                w.palette = Some(palette::Palette::keybinds(list));
                w.settings = None;
                w.window.request_redraw();
                true
            }
            Action::ToggleCommandPalette => {
                w.popup = None;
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
            | Action::SetWindowTheme(_)
            | Action::CheckForUpdates
            | Action::InstallUpdate
            | Action::Crash
            | Action::NewWindow
            | Action::NewTab
            | Action::NewSpace
            | Action::GotoSpace(_)
            | Action::MoveSpace(_)
            | Action::GotoAgent(_)
            | Action::ToggleTabOverview
            | Action::MoveTabToNewWindow
            | Action::NewWorktree
            | Action::AddMachine
            | Action::RemoveMachine(_)
            | Action::StopTerminal(_)
            | Action::PeekTerminal(_)
            | Action::OpenTerminal(_)
            | Action::StopBackground
            | Action::StartAgent(_)
            | Action::StartChat(_)
            | Action::AgentTerminal(_)
            | Action::ToggleChat
            | Action::ToggleDictation
            | Action::DictationLanguage(_)
            | Action::ChatHistory
            | Action::EditFile(_)
            | Action::ResetSettings
            | Action::ImportSettings(_)
            | Action::RunCommand(_)
            | Action::NewCommand
            | Action::EditCommand(_)
            | Action::DeleteCommand(_)
            | Action::StartTemplate(_)
            | Action::OpenSpace(_)
            | Action::RestartCore
            | Action::InstallCli
            | Action::NewSpaceDialog
            | Action::RetryWorkspaceSetup
            | Action::ProjectSearch(_)
            | Action::AgentFeed(_)
            | Action::FindRepositories
            | Action::WorkspaceNote
            | Action::WorkspaceStatus
            | Action::SetWorkspaceStatus(..)
            | Action::JumpSpace
            | Action::GitReview(_)
            | Action::GitSync(_)
            | Action::GitCommit
            | Action::DraftCommit
            | Action::ReviewChanges(_)
            | Action::PullRequest(_)
            | Action::WorkspaceFrom(_)
            | Action::ReviewConflicts
            | Action::ResolveConflicts(_)
            | Action::ToggleSpaceMute
            | Action::ToggleSpacePin
            | Action::ToggleSpaceSleep
            | Action::MoveToSpace(_)
            | Action::CopyLastOutput
            | Action::SendToAgent(..)
            | Action::ForkAgent(_)
            | Action::HandOff(..)
            | Action::GoOnWith(..)
            | Action::MoveSpacePicker
            | Action::MoveSpaceToWindow(_)
            | Action::MoveTo(..)
            | Action::MoveToNewSpace(_)
            | Action::ArchiveSpace
            | Action::ArchivedSpaces
            | Action::RestoreArchive(_)
            | Action::NewMenu
            | Action::ShowWelcome
            | Action::ShowWhatsNew
            | Action::SpaceMenu
            | Action::ConnectAgent(_)
            | Action::SaveSpacePreset
            | Action::TogglePresetLaunch(_)
            | Action::DeleteSpacePreset(_)
            | Action::OpenWorktree
            | Action::DeleteWorktree
            | Action::CleanWorktrees
            | Action::CleanWorktreesAt(_)
            | Action::GotoTerminal(_)
            | Action::Resources(_)
            | Action::Schedules
            | Action::NewSchedule
            | Action::Spending
            | Action::Extensions(_)
            | Action::Helpers(_)
            | Action::OpenPort(_)
            | Action::OpenBrowser(_)
            | Action::OpenIn(_)
            | Action::OpenLink(_)
            | Action::KeepAwake(_)
            | Action::OpenFolder(_)
            | Action::FolderGone(_)
            | Action::CloseSpace
            | Action::GotoTab(_)
            | Action::CloseTab(_)
            | Action::CloseWindow
            | Action::CloseAllWindows
            | Action::Quit
            | Action::GotoWindow(_)
            | Action::ToggleSecureInput
            | Action::PromptTitle { .. }
            | Action::ToggleSidebar
            | Action::ToggleTerminalMode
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
        let mut globals = self.user.keybinds.globals();
        globals.retain(|_| !self.recording_key);
        let triggers: Vec<_> = globals.iter().map(|(t, _)| t.clone()).collect();
        self.global_actions = globals.into_iter().map(|(_, b)| b.action).collect();
        let proxy = self.proxy.clone();
        let failed = os::hotkeys::register(&triggers, move |i| {
            let _ = proxy.send_event(UserEvent::GlobalKey(i));
        });
        for t in failed {
            eprintln!("ring: global keybind `{t}` could not be registered");
        }
    }

    fn install_menu_bar(&mut self) {
        let themes = config::list_themes(&config::config_dir());
        let none = engine::keybind::Keybinds::default();
        let kept;
        let keys = if self.recording_key {
            &none
        } else if self.program_keys {
            kept = self.user.keybinds.only(engine::keybind::kept_from_programs);
            &kept
        } else {
            &self.user.keybinds
        };
        let bar = menu::MenuBar::build(keys, &themes, &self.theme_name);
        bar.install();
        bar.set_secure_input(self.secure_input);
        self.menu_bar = Some(bar);
    }

    /// Opens the "+" menu (terminal, agents, space, worktrees).
    /// The "+" menu (drawn by Ringmaster): a terminal, an agent, a space or a
    /// worktree. Hangs under the mouse (`at_mouse`, a click), else under
    /// the tab row's "+".
    fn show_new_menu(&mut self, at_mouse: bool) {
        use popup::Entry;
        self.drag = None;
        let found = self.agents_found.lock().ok().and_then(|f| f.clone());
        let keys = |a: &Action| {
            self.user
                .keybinds
                .triggers_for(a)
                .first()
                .map(menu::trigger_label)
                .unwrap_or_default()
        };
        let item = |label: &str, a: Action| Entry {
            keys: keys(&a),
            ..Entry::item(label, a)
        };
        let mut entries = vec![
            Entry {
                symbol: Some("terminal"),
                ..item("Terminal", Action::NewTab)
            },
            Entry::separator(),
            item(
                "Agents Needing You",
                Action::AgentFeed(activity::View::Attention),
            ),
            item("Agent Activity", Action::AgentFeed(activity::View::History)),
            Entry::separator(),
            Entry::heading("Start an agent"),
        ];
        if cfg!(target_os = "macos") {
            let browser = Entry {
                symbol: Some("globe"),
                ..item("Browser", Action::OpenBrowser(String::new()))
            };
            entries.insert(1, browser);
        }
        let (own, bad) = profiles::load();
        for l in profiles::listed(&own, found.as_deref()) {
            let name = match l.there {
                true => l.name,
                false => format!("{} — not installed", l.name),
            };
            let mut e = Entry::item(name, Action::StartAgent(l.id.clone()));
            e.enabled = l.there;
            e.icon = icons::find(&l.agent);
            // The other view by its button.
            if l.there && chat::supports(&l.agent) && self.spawn_machine().is_none() {
                if self.opens_as_chat(&l.id) {
                    e.detail = "chat".into();
                    e.edit = Some(Action::AgentTerminal(l.id));
                    e.edit_symbol = "terminal";
                } else {
                    e.edit = Some(Action::StartChat(l.id));
                    e.edit_symbol = "bubble.left";
                }
            }
            entries.push(e);
        }
        for b in bad {
            entries.push(Entry::hint(format!("agents.toml: {b}")));
        }
        entries.push(Entry {
            symbol: Some("clock.arrow.circlepath"),
            ..item("Continue a Session…", Action::ChatHistory)
        });
        entries.push(Entry {
            symbol: Some("calendar.badge.clock"),
            ..item("Schedule a Prompt…", Action::NewSchedule)
        });
        // The user's agent templates (role + command).
        let templates: Vec<daemon::templates::Template> = daemon::templates::list()
            .into_iter()
            .filter_map(|(_, t)| t.ok())
            .collect();
        if !templates.is_empty() {
            entries.push(Entry::separator());
            entries.push(Entry::heading("Templates"));
            for t in templates {
                let program = t
                    .command
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let mut e = Entry::item(t.name.clone(), Action::StartTemplate(t.name.clone()));
                e.icon = icons::find(&program);
                e.detail = t.description.clone();
                entries.push(e);
            }
        }
        // Quick commands, then a row that makes one.
        entries.push(Entry::separator());
        entries.push(Entry::heading("Commands"));
        for c in quickcmd::load() {
            let mut e = Entry::item(c.name.clone(), Action::RunCommand(c.name.clone()));
            e.keys = if c.key.is_empty() {
                String::new()
            } else {
                quickcmd::key_label(&c.key)
            };
            e.detail = c.command.clone();
            e.remove = Some(Action::DeleteCommand(c.name.clone()));
            e.edit = Some(Action::EditCommand(c.name.clone()));
            e.symbol = Some("bolt");
            entries.push(e);
        }
        entries.push(Entry {
            symbol: Some("plus"),
            ..item("New Command…", Action::NewCommand)
        });
        entries.push(Entry::separator());
        let saved = Self::saved_space_entries();
        if !saved.is_empty() {
            entries.push(Entry::heading("Saved spaces"));
            entries.extend(saved);
            entries.push(Entry::separator());
        }
        entries.extend(self.make_space_entries(true));
        self.place_popup(entries, at_mouse, None);
    }

    /// Rows that make a space: New Space…, Empty Space and, in a git
    /// repository, worktrees (`all`: also Open Worktree…). Each says in a
    /// few words what it does.
    fn make_space_entries(&self, all: bool) -> Vec<popup::Entry> {
        use popup::Entry;
        let item = |label: &str, detail: &str, sym: &'static str, a: Action| Entry {
            symbol: Some(sym),
            keys: self
                .user
                .keybinds
                .triggers_for(&a)
                .first()
                .map(menu::trigger_label)
                .unwrap_or_default(),
            detail: detail.into(),
            ..Entry::item(label, a)
        };
        let local = win_ref!(self)
            .and_then(|w| w.book.space(w.book.current_space()))
            .is_none_or(|s| s.machine.is_none());
        let repo = local
            && self.space_folder().is_some_and(|d| {
                worktree::toplevel(&d).is_ok() || !taskfolder::repos(&d).is_empty()
            });
        let on = match self.space_folder().filter(|_| repo) {
            Some(d) => pr::hub::guess(&d),
            None => pr::hub::Service::GitHub,
        };
        let from = format!("issue, {}, branch", on.request());
        let mut out = vec![
            item(
                "New Space…",
                "folder, agent, panes",
                "plus.rectangle.on.folder",
                Action::NewSpaceDialog,
            ),
            item(
                "Empty Space",
                "a shell, same folder",
                "rectangle.dashed",
                Action::NewSpace,
            ),
        ];
        if repo || all {
            let mut wt = item(
                "New Worktree…",
                "new branch",
                "arrow.triangle.branch",
                Action::NewWorktree,
            );
            wt.enabled = repo;
            out.push(wt);
            let mut from = item(
                "New Worktree From…",
                &from,
                chrome::PULL_SYMBOL,
                Action::WorkspaceFrom(String::new()),
            );
            from.enabled = repo;
            out.push(from);
        }
        if all {
            let mut open = item("Open Worktree…", "", "folder", Action::OpenWorktree);
            open.enabled = repo;
            out.push(open);
            out.push(item(
                "Clean Up Worktrees…",
                "which can go",
                "wand.and.sparkles",
                Action::CleanWorktrees,
            ));
        }
        out
    }

    /// Saved spaces (presets): open on click, × or Backspace deletes.
    fn saved_space_entries() -> Vec<popup::Entry> {
        presets::list()
            .0
            .into_iter()
            .map(|p| popup::Entry {
                detail: {
                    let home = dirs::home_dir().unwrap_or_default();
                    let dir = p.folder();
                    spaceform::tilde(&dir, &home)
                },
                remove: Some(Action::DeleteSpacePreset(p.name.clone())),
                symbol: Some("folder"),
                ..popup::Entry::item(p.name.clone(), Action::OpenSpace(p.name))
            })
            .collect()
    }

    /// The SPACES "+" menu: make a space, or open or delete a saved one.
    fn show_space_menu(&mut self, clicked: bool) {
        use popup::Entry;
        self.drag = None;
        let mut entries = vec![Entry::heading("New space")];
        entries.extend(self.make_space_entries(false));
        entries.push(Entry::item("Jump to Workspace…", Action::JumpSpace));
        entries.push(Entry::item("Archived Spaces…", Action::ArchivedSpaces));
        entries.push(Entry::separator());
        entries.push(Entry::heading("Saved spaces"));
        let saved = Self::saved_space_entries();
        let any = !saved.is_empty();
        if any {
            entries.extend(saved);
        } else {
            entries.push(Entry::hint("None yet. To save one:"));
            entries.push(Entry::hint("right-click a space → Save as Preset"));
        }
        entries.push(Entry::separator());
        entries.push(Entry::hint(if any {
            "↵ open\u{2003} ⌫ delete\u{2003} esc close"
        } else {
            "↵ open\u{2003} esc close"
        }));
        // Hangs from the "+" itself, left edges lined up.
        let plus = win_ref!(self).and_then(|w| {
            w.hits
                .iter()
                .rev()
                .find(|(_, u)| matches!(u, Ui::Side(sidebar::Click::NewSpace)))
                .map(|(r, _)| *r)
        });
        self.place_popup(entries, true, plus);
        // From the keyboard: the first row is highlighted, ready for ↵.
        if !clicked
            && let Some(w) = win!(self)
            && let Some(pop) = &mut w.popup
        {
            pop.step(1);
        }
    }

    /// Shows a drawn menu: under `under` (its left edge), else under the
    /// mouse (`at_mouse`), else under the tab row's "+".
    fn place_popup(&mut self, entries: Vec<popup::Entry>, at_mouse: bool, under: Option<Rect>) {
        let (mx, my) = (self.mouse.x as usize, self.mouse.y as usize);
        let Some(w) = win!(self) else { return };
        let width = w.window.inner_size().width as usize;
        let cell = w.renderer.ui_w;
        let button = w
            .hits
            .iter()
            .find(|(_, u)| matches!(u, Ui::NewMenu))
            .map(|(r, _)| *r);
        let mut pop = match button.filter(|_| !at_mouse) {
            _ if under.is_some() => {
                let r = under.unwrap_or_default();
                let mut pop = popup::Popup::new(entries, (r.x, r.y + r.h));
                pop.from_left = true;
                pop
            }
            // Under the tab row's "+", right edges lined up.
            Some(r) => popup::Popup::new(entries, (r.x + r.w, r.y + r.h)),
            None if at_mouse => {
                // Under the row that was clicked (tab row or sidebar).
                let top = my - my % w.renderer.ui_h.max(1) + w.renderer.ui_h * 3 / 2;
                let mut pop = popup::Popup::new(entries, (mx + cell, top));
                if mx < width / 2 {
                    pop.from_left = true;
                    pop.anchor.0 = mx.saturating_sub(cell);
                }
                pop
            }
            None => popup::Popup::new(entries, (width.saturating_sub(cell), w.tab_bar_px())),
        };
        if !at_mouse {
            pop.step(1);
        }
        w.palette = None;
        w.popup = Some(pop);
        w.window.request_redraw();
    }

    /// Opens the New Space window, starting in the current space's folder.
    /// Runs a quick command where it says: a new tab or a split (typed
    /// into its shell once it's ready, so it stays a shell afterwards), the
    /// focused terminal, or a background terminal in the core.
    fn run_quick_command(&mut self, c: &quickcmd::QuickCommand) -> Result<(), String> {
        let empty = win_ref!(self).is_none_or(|w| w.empty);
        let here = if empty {
            self.user.config.start_dir()
        } else {
            self.space_folder()
                .unwrap_or_else(|| self.inherited_cwd(self.user.config.tab_inherit_cwd))
        };
        let cwd = quickcmd::folder(c, here);
        if !cwd.is_dir() {
            return Err(format!("no folder {}", cwd.display()));
        }
        let open = match c.open {
            // Nothing to split or type into in an empty window.
            quickcmd::Open::Split | quickcmd::Open::Current if empty => quickcmd::Open::Tab,
            o => o,
        };
        match open {
            quickcmd::Open::Tab => {
                let id = self.new_tab(cwd, None, empty)?;
                self.type_into(id, c.command.trim());
            }
            quickcmd::Open::Split => {
                let id = self
                    .split_at(engine::layout::Direction::Right, cwd, None)
                    .ok_or("couldn't split the pane")?;
                self.type_into(id, c.command.trim());
            }
            quickcmd::Open::Current => {
                let w = win!(self).ok_or("no window")?;
                let id = w.focused;
                let p = w.panes.get_mut(&id).ok_or("no terminal in focus")?;
                if p.read_only {
                    return Err("the terminal is read-only".into());
                }
                p.pty
                    .write(format!("{}\r", quickcmd::current_line(c)).as_bytes());
                w.window.request_redraw();
            }
            quickcmd::Open::Background => {
                let spec = daemon::server::default_spec(
                    &self.user,
                    &[c.command.trim().to_string()],
                    cwd.clone(),
                );
                let client = self.core_client()?;
                client
                    .call(daemon::proto::Op::Run(daemon::proto::Run {
                        spec: Some(spec),
                        cwd: Some(cwd.to_string_lossy().into_owned()),
                        name: Some(c.name.clone()),
                        notify: false,
                        ..Default::default()
                    }))
                    .map_err(|e| e.message)?;
                self.push_toast(
                    format!("{} runs in the background", c.name),
                    "The sidebar lists it under Background.".into(),
                    "done",
                    None,
                );
                self.refresh_core_infos();
            }
        }
        Ok(())
    }

    /// Opens the Quick Command window (new or editing) in the active window.
    fn open_command_form(&mut self, form: quickcmd::CommandForm) {
        let Some(w) = win!(self) else { return };
        w.palette = None;
        w.popup = None;
        w.settings_back = w.settings.take();
        w.space_form = None;
        w.cmd_form = Some(form);
        w.window.request_redraw();
        self.set_recording();
    }

    /// ⌘W with something open over the terminal closes that, like Esc, and
    /// not the terminal behind it.
    fn close_panel(&mut self) -> bool {
        let Some(w) = win!(self) else { return false };
        if w.cmd_form.is_some() {
            self.close_command_form();
            return true;
        }
        let closed = w.popup.take().is_some()
            || w.palette.take().is_some()
            || w.space_form.take().is_some()
            || w.notice.take().is_some()
            || w.settings.take().is_some()
            || (w.panes.get(&w.focused)).is_some_and(|p| p.chat_view.borrow_mut().close_larger());
        if closed {
            w.window.request_redraw();
        }
        closed
    }

    fn close_command_form(&mut self) {
        if let Some(w) = win!(self) {
            w.cmd_form = None;
            if let Some(back) = w.settings_back.take() {
                w.settings = Some(back);
            }
            w.window.request_redraw();
        }
        self.set_recording();
    }

    /// While a key is recorded (the Quick Command window, Settings >
    /// Shortcuts) the menu bar has no shortcuts and no hotkey works
    /// everywhere: the window would never see those keys. Ringmaster's own
    /// bindings still run them.
    fn set_recording(&mut self) {
        let on = self.wins.values().any(|w| {
            let shortcut = w.settings.is_some() && w.shortcuts.recording.is_some();
            w.has_focus && (w.cmd_form.is_some() || shortcut)
        });
        if self.recording_key != on {
            self.recording_key = on;
            self.install_menu_bar();
            self.register_globals();
        }
    }

    /// Writes commands.toml and applies it (hotkeys, palette, menus);
    /// false (and a toast) if it couldn't be written.
    fn save_commands(&mut self, commands: &[quickcmd::QuickCommand]) -> bool {
        if let Err(e) = quickcmd::save_to(&quickcmd::path(), commands) {
            self.error_toast("Couldn't save the commands", &e);
            return false;
        }
        self.reload_config();
        true
    }

    /// A click in the Quick Command window.
    fn cmd_form_click(&mut self, event_loop: &ActiveEventLoop, h: chrome::CmdHit) {
        use quickcmd::Field;
        let Some(w) = win!(self) else { return };
        let Some(f) = &mut w.cmd_form else { return };
        match h {
            chrome::CmdHit::Focus(field @ (Field::Save | Field::Cancel | Field::Delete)) => {
                f.focus = field;
                self.cmd_form_run(event_loop, field);
                return;
            }
            chrome::CmdHit::Focus(field) => f.focus = field,
            chrome::CmdHit::Step(field, d) => {
                f.focus = field;
                f.step(field, d);
            }
            chrome::CmdHit::ClearKey => {
                f.focus = Field::Key;
                f.clear_key();
            }
            chrome::CmdHit::Choose => {
                let typed = worktree::expand(f.folder.query.trim());
                let start = if f.folder.query.trim().is_empty() || !typed.is_dir() {
                    dirs::home_dir().unwrap_or_default()
                } else {
                    typed
                };
                let (wid, proxy) = (w.window.id(), self.proxy.clone());
                os::choose_folder(&w.window, &start, move |path| {
                    let _ = proxy.send_event(UserEvent::FolderPicked(wid, path));
                });
            }
        }
        w.window.request_redraw();
    }

    /// The Quick Command window's buttons.
    fn cmd_form_run(&mut self, event_loop: &ActiveEventLoop, field: quickcmd::Field) {
        use quickcmd::Field;
        let Some(f) = win_ref!(self).and_then(|w| w.cmd_form.as_ref()) else {
            return;
        };
        match field {
            Field::Cancel => self.close_command_form(),
            Field::Delete => {
                if let Some(name) = f.editing.clone() {
                    self.perform(event_loop, &Action::DeleteCommand(name));
                }
            }
            _ => {
                let all = quickcmd::load();
                let Ok(commands) = f.apply(&all) else {
                    // The window says what's missing; stay open.
                    if let Some(w) = win_ref!(self) {
                        w.window.request_redraw();
                    }
                    return;
                };
                let name = f.name.query.trim().to_string();
                let key = f.key.trim().to_string();
                if self.save_commands(&commands) {
                    self.close_command_form();
                    let body = if key.is_empty() {
                        "In the + menu and the palette.".to_string()
                    } else {
                        format!("{} runs it.", quickcmd::key_label(&key))
                    };
                    self.push_toast(format!("Saved {name}"), body, "done", None);
                }
            }
        }
        self.redraw_all();
    }

    /// Keys in the Quick Command window: on Hotkey a key press with ⌘, ⌃
    /// or ⌥ becomes the hotkey (Backspace clears it); elsewhere like the
    /// New Space window.
    fn cmd_form_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use quickcmd::Field;
        use winit::keyboard::NamedKey;
        if win_ref!(self).is_none_or(|w| w.cmd_form.is_none()) {
            return false;
        }
        let edit = self.edit_key(event);
        let (cmd, ctrl, shift) = (
            self.modifiers.super_key(),
            self.modifiers.control_key(),
            self.modifiers.shift_key(),
        );
        let mods = input::mods_bits(self.modifiers);
        let ch = input::physical_char(event.physical_key);
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        let focus = win_ref!(self)
            .and_then(|w| w.cmd_form.as_ref())
            .map(|f| f.focus);
        // Recording: any key with ⌘/⌃/⌥ is the hotkey.
        if focus == Some(Field::Key)
            && let Some(key) = quickcmd::record(&event.logical_key, ch, mods)
        {
            let taken = engine::keybind::parse_trigger(&key)
                .ok()
                .and_then(|t| self.user.keybinds.lookup(&t).map(|b| b.text.clone()));
            let editing = win_ref!(self)
                .and_then(|w| w.cmd_form.as_ref())
                .and_then(|f| f.editing.clone());
            // Its own hotkey isn't "taken".
            let taken = taken.filter(|t| {
                editing
                    .as_ref()
                    .is_none_or(|n| *t != format!("run_command:{n}"))
            });
            if let Some(f) = win!(self).and_then(|w| w.cmd_form.as_mut()) {
                f.set_key(key, taken);
            }
            self.redraw_all();
            return true;
        }
        let Some(w) = win!(self) else { return false };
        let Some(f) = &mut w.cmd_form else {
            return false;
        };
        let on_text = matches!(f.focus, Field::Name | Field::Command | Field::Folder);
        match named {
            Some(NamedKey::Escape) => {
                self.close_command_form();
                return true;
            }
            Some(NamedKey::Tab) => f.move_focus(if shift { -1 } else { 1 }),
            Some(NamedKey::ArrowDown) => f.move_focus(1),
            Some(NamedKey::ArrowUp) => f.move_focus(-1),
            Some(NamedKey::Enter) => {
                let field = match f.focus {
                    b @ (Field::Cancel | Field::Delete) => b,
                    _ => Field::Save,
                };
                self.cmd_form_run(event_loop, field);
                return true;
            }
            Some(NamedKey::Backspace | NamedKey::Delete) if f.focus == Field::Key => f.clear_key(),
            Some(NamedKey::ArrowLeft | NamedKey::ArrowRight) if !on_text => {
                let d = if named == Some(NamedKey::ArrowLeft) {
                    -1
                } else {
                    1
                };
                let field = f.focus;
                f.step(field, d);
            }
            Some(NamedKey::Space) if !on_text => {
                let field = f.focus;
                if matches!(field, Field::Save | Field::Cancel | Field::Delete) {
                    self.cmd_form_run(event_loop, field);
                    return true;
                }
                f.step(field, 1);
            }
            _ => {
                if let Some(text) = f.text_mut() {
                    if let Some(e) = edit {
                        text.edit(e);
                    } else if cmd && ch == Some('v') {
                        if let Some(t) = pbpaste() {
                            text.insert(&t.replace(['\n', '\r'], ""));
                        }
                    } else if cmd {
                        return false; // Cmd shortcuts still work.
                    } else if !ctrl
                        && let Some(t) = event
                            .text
                            .as_deref()
                            .filter(|t| !t.chars().any(char::is_control))
                    {
                        text.insert(t);
                    }
                } else if cmd {
                    return false;
                }
            }
        }
        w.window.request_redraw();
        true
    }

    fn open_space_form(&mut self) {
        let agents = self.agents_here();
        let agents = agents.into_iter().map(|l| (l.name, l.id)).collect();
        let home = dirs::home_dir().unwrap_or_default();
        let folder = self
            .space_folder()
            .unwrap_or_else(|| self.user.config.start_dir());
        // The next task is made of the originals too.
        let folder = taskfolder::read(&folder).map_or(folder, |t| t.from);
        let form = spaceform::SpaceForm::new(&spaceform::tilde(&folder, &home), agents)
            .with_recent(spaceform::load_recent(&recent_folders_path()));
        let chats = self.user.config.opens_chats();
        let form = spaceform::SpaceForm {
            chats,
            prefix: self.user.config.branch_prefix.trim().to_string(),
            profiles: profiles::load().0,
            ..form
        };
        if win_ref!(self).is_none() {
            return;
        }
        let Some(w) = win!(self) else { return };
        w.palette = None;
        w.popup = None;
        w.settings = None;
        w.space_form = Some(form);
        w.window.request_redraw();
    }

    /// A click in the New Space window.
    fn form_click(&mut self, event_loop: &ActiveEventLoop, h: chrome::FormHit) {
        use spaceform::Field;
        let Some(w) = win!(self) else { return };
        let Some(f) = &mut w.space_form else { return };
        match h {
            chrome::FormHit::Focus(field @ (Field::Create | Field::Cancel | Field::Empty)) => {
                f.focus = field;
                self.form_run(event_loop, field);
                return;
            }
            chrome::FormHit::Focus(field) => f.focus = field,
            chrome::FormHit::RepoAt(i) => (f.focus, f.repo_at) = (Field::Repos, i),
            chrome::FormHit::Repo(i) => {
                f.focus = Field::Repos;
                f.toggle_repo(i);
            }
            chrome::FormHit::Step(field, d) => {
                f.focus = field;
                f.step(field, d);
            }
            chrome::FormHit::Choose => {
                let start = f.folder_path();
                let start = if start.is_dir() {
                    start
                } else {
                    dirs::home_dir().unwrap_or_default()
                };
                let (wid, proxy) = (w.window.id(), self.proxy.clone());
                os::choose_folder(&w.window, &start, move |path| {
                    let _ = proxy.send_event(UserEvent::FolderPicked(wid, path));
                });
            }
        }
        w.window.request_redraw();
    }

    /// The New Space window's buttons: create the space (and save it as a
    /// preset), an empty space, or cancel.
    fn form_run(&mut self, event_loop: &ActiveEventLoop, field: spaceform::Field) {
        use spaceform::Field;
        let Some(w) = win!(self) else { return };
        if w.space_form.is_none() {
            return;
        }
        match field {
            Field::Cancel => w.space_form = None,
            Field::Empty => {
                w.space_form = None;
                self.perform(event_loop, &Action::NewSpace);
            }
            _ => self.create_from_form(),
        }
        self.redraw_all();
    }

    fn create_from_form(&mut self) {
        let Some(w) = win!(self) else { return };
        let Some(f) = &w.space_form else { return };
        let mut preset = match f.to_preset() {
            Ok(p) => p,
            Err(e) => {
                // The window says what's missing; stay open.
                w.window.request_redraw();
                self.error_toast("Couldn't create workspace", &e);
                return;
            }
        };
        let (save, make_worktree) = (f.save, f.worktree);
        let folder = f.folder_path();
        let start = Some(f.start.query.trim().to_string());
        let tree = make_worktree.then(|| NewTree {
            branch: f.branch_name(),
            start: start.filter(|s| !s.is_empty() && s != "HEAD"),
            // `to_preset` has checked them.
            only: f.only_folders().unwrap_or_default(),
            repos: f.picked_repos(),
        });
        let typed = f.folder.query.trim().to_string();
        let why = match f.work.clone().filter(|_| make_worktree) {
            Some(work) => Why::Work(work),
            None => Why::Itself,
        };
        w.space_form = None;
        let _ = spaceform::remember(&recent_folders_path(), &typed);
        let (all, _) = profiles::load();
        for cmd in preset.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            let agent = profiles::agent_of(&all, cmd);
            if self.user.config.opens_chats() && chat::supports(&agent) {
                *cmd = format!("{CHAT_COMMAND}{cmd}");
            }
        }
        self.create_workspace(preset, folder, tree, save, why);
    }

    /// Keys in the New Space window: Tab/arrows move, ←→ change, Space
    /// flips, Enter creates, Esc cancels; text fields edit as usual.
    /// Keys while the welcome / What's New sheet shows: Escape closes it,
    /// Enter presses its default button; other keys wait.
    fn notice_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let Some(w) = win!(self) else { return false };
        if w.notice.is_none() {
            return false;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                w.notice = None;
                w.window.request_redraw();
            }
            Key::Named(NamedKey::Enter) => self.notice_button(event_loop, 0),
            _ => {}
        }
        true
    }

    /// A button of the sheet: the welcome's second one connects Claude
    /// Code; any other just closes it.
    fn notice_button(&mut self, event_loop: &ActiveEventLoop, i: usize) {
        let Some(w) = win!(self) else { return };
        let Some(n) = w.notice.take() else { return };
        w.window.request_redraw();
        if n.kind == notice::Kind::Welcome && i == 1 {
            self.perform(event_loop, &Action::ConnectAgent("claude".into()));
        }
    }

    /// Shows a sheet in the front window.
    fn show_notice(&mut self, n: notice::Notice) {
        let front = self
            .key_win
            .filter(|id| Some(*id) != self.quick && self.wins.contains_key(id))
            .or_else(|| self.regular_windows().next().map(|(id, _)| *id));
        if let Some(w) = front.and_then(|id| self.wins.get_mut(&id)) {
            w.popup = None;
            w.palette = None;
            w.notice = Some(n);
            w.window.request_redraw();
        }
    }

    /// At launch: the welcome the first time, What's New after an update;
    /// either is shown once (`seen.toml` remembers this version).
    fn launch_notice(&mut self, used_before: bool) {
        let path = notice::path();
        let seen = notice::load(&path);
        let current = env!("CARGO_PKG_VERSION");
        if let Some(n) = notice::at_launch(seen.as_ref(), used_before, current) {
            self.show_notice(n);
        }
        if seen.as_ref().is_none_or(|s| s.version != current) {
            let mark = notice::Seen {
                version: current.into(),
            };
            if let Err(e) = notice::save(&path, &mark) {
                eprintln!("ring: {}: {e}", path.display());
            }
        }
    }

    fn form_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use spaceform::Field;
        use winit::keyboard::NamedKey;
        if win_ref!(self).is_none_or(|w| w.space_form.is_none()) {
            return false;
        }
        let edit = self.edit_key(event);
        let (cmd, ctrl, shift) = (
            self.modifiers.super_key(),
            self.modifiers.control_key(),
            self.modifiers.shift_key(),
        );
        let ch = input::physical_char(event.physical_key);
        let Some(w) = win!(self) else { return false };
        let Some(f) = &mut w.space_form else {
            return false;
        };
        let named = match &event.logical_key {
            Key::Named(n) => Some(*n),
            _ => None,
        };
        let on_text = matches!(
            f.focus,
            Field::Name | Field::Folder | Field::Branch | Field::Start | Field::Only
        );
        match named {
            Some(NamedKey::Escape) => w.space_form = None,
            Some(NamedKey::Tab) => f.move_focus(if shift { -1 } else { 1 }),
            Some(NamedKey::ArrowDown) => f.move_focus(1),
            Some(NamedKey::ArrowUp) => f.move_focus(-1),
            Some(NamedKey::Enter) => {
                let field = match f.focus {
                    b @ (Field::Cancel | Field::Empty) => b,
                    _ => Field::Create,
                };
                self.form_run(event_loop, field);
                return true;
            }
            Some(NamedKey::ArrowLeft | NamedKey::ArrowRight) if !on_text => {
                let d = if named == Some(NamedKey::ArrowLeft) {
                    -1
                } else {
                    1
                };
                let field = f.focus;
                f.step(field, d);
            }
            Some(NamedKey::Space) if !on_text => {
                let field = f.focus;
                if matches!(field, Field::Create | Field::Cancel | Field::Empty) {
                    self.form_run(event_loop, field);
                    return true;
                }
                match field {
                    Field::Repos => f.toggle_repo(f.repo_at),
                    _ => f.step(field, 1),
                }
            }
            _ => {
                if f.focus == Field::Folder {
                    f.moved();
                } else if f.focus == Field::Start {
                    f.start_at = None;
                }
                if let Some(text) = f.text_mut() {
                    if let Some(e) = edit {
                        text.edit(e);
                    } else if cmd && ch == Some('v') {
                        if let Some(t) = pbpaste() {
                            text.insert(&t.replace(['\n', '\r'], ""));
                        }
                    } else if cmd {
                        return false; // Cmd shortcuts still work.
                    } else if !ctrl
                        && let Some(t) = event
                            .text
                            .as_deref()
                            .filter(|t| !t.chars().any(char::is_control))
                    {
                        text.insert(t);
                    }
                } else if cmd {
                    return false;
                }
            }
        }
        w.window.request_redraw();
        true
    }

    /// Runs the drawn menu's row `i` (if it can be picked) and closes it.
    fn popup_pick(&mut self, event_loop: &ActiveEventLoop, action: Option<Action>) {
        if let Some(w) = win!(self) {
            w.popup = None;
            w.window.request_redraw();
        }
        if let Some(a) = action {
            self.perform(event_loop, &a);
            self.redraw_all();
        }
    }

    /// Keys while the drawn menu is open: arrows, Enter, Esc, 1–9.
    fn popup_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        let Some(w) = win!(self) else { return false };
        let Some(pop) = &mut w.popup else {
            return false;
        };
        let digit = input::physical_char(event.physical_key).filter(|c| c.is_ascii_digit());
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => w.popup = None,
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::Tab) => pop.step(1),
            Key::Named(NamedKey::ArrowUp) => pop.step(-1),
            Key::Named(NamedKey::Enter) => {
                let a = pop.chosen();
                self.popup_pick(event_loop, a);
                return true;
            }
            Key::Named(NamedKey::Backspace) | Key::Named(NamedKey::Delete) => {
                if let Some(a) = pop.chosen_removal() {
                    self.popup_pick(event_loop, Some(a));
                    return true;
                }
            }
            _ => {
                if let Some(d) = digit
                    && let Some(a) = pop.by_digit(d)
                {
                    self.popup_pick(event_loop, Some(a));
                    return true;
                }
            }
        }
        w.window.request_redraw();
        true
    }

    fn on_right_click(&mut self) {
        // A menu swallows mouse events; don't let an old drag continue.
        self.drag = None;
        if self.mic_under_mouse().is_some() {
            return self.dictation_menu();
        }
        if self.tools_menu() {
            return;
        }
        // On a space or a tab: show it, then its menu.
        match self.ui_hit().map(|h| h.1) {
            Some(Ui::PanelRow(kind, index)) => {
                let Some(w) = win_ref!(self) else { return };
                let Some(view) = w.panel(kind) else { return };
                let Some(row) = view.rows.get(index) else {
                    return;
                };
                let Some(root) = view.root.clone() else {
                    return;
                };
                let git = kind == panels::Kind::Changes || worktree::toplevel(&root).is_ok();
                let window = w.window.clone();
                let target = menu::FileTarget {
                    line: row.line,
                    window: window.id(),
                    space: w.book.current_space(),
                    kind,
                    root,
                    path: row.path.clone(),
                };
                let apps = self.open_in_apps();
                let (menu, commands) =
                    menu::file_menu(&self.user.keybinds, target, row.dir, git, &apps);
                self.context_commands = commands;
                menu::show_context_menu(&menu, &window);
                return;
            }
            Some(Ui::Side(sidebar::Click::Window((wid, tab)))) => {
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.show_tab(tab);
                }
                self.redraw_all();
                let folder = win_ref!(self)
                    .and_then(|w| w.book.space(w.book.current_space()))
                    .filter(|s| s.machine.is_none())
                    .and_then(|_| self.space_folder());
                let top = folder.as_deref().and_then(|d| worktree::toplevel(d).ok());
                let task = folder.as_deref().filter(|_| top.is_none());
                let several = task.is_some_and(|d| !taskfolder::repos(d).is_empty());
                let task = folder.as_deref().and_then(taskfolder::read).is_some();
                let worktree = folder
                    .as_deref()
                    .and_then(|d| worktree::list(d).ok())
                    .is_some_and(|l| l.iter().any(|w| !w.main && Some(&w.path) == top.as_ref()));
                let (menu, commands) = {
                    let preset = win_ref!(self)
                        .and_then(|w| w.book.space(w.book.current_space()))
                        .and_then(|s| s.preset.clone())
                        .and_then(|name| presets::find(&name))
                        .map(|p| (p.name, p.open_on_launch));
                    let muted = win_ref!(self)
                        .and_then(|w| w.book.space(w.book.current_space()))
                        .is_some_and(|s| s.muted);
                    let space = menu::SpaceFacts {
                        repo: top.is_some() || several,
                        worktree: worktree || task,
                        preset,
                        muted,
                        pinned: win_ref!(self)
                            .and_then(|w| w.book.space(w.book.current_space()))
                            .is_some_and(|s| s.pinned),
                        asleep: win_ref!(self).is_some_and(Win::asleep),
                        ports: self.ports_in(&self.space_panes()),
                        apps: match &folder {
                            Some(_) => self.open_in_apps(),
                            None => Vec::new(),
                        },
                        links: self.space_links(),
                    };
                    menu::space_menu(&self.user.keybinds, &space)
                };
                self.context_commands = commands;
                if let Some(w) = win_ref!(self) {
                    let window = w.window.clone();
                    menu::show_context_menu(&menu, &window);
                }
                return;
            }
            Some(Ui::Side(sidebar::Click::Machine(target))) => {
                let (menu, commands) = menu::machine_menu(&self.user.keybinds, &target);
                self.context_commands = commands;
                if let Some(w) = win_ref!(self) {
                    let window = w.window.clone();
                    menu::show_context_menu(&menu, &window);
                }
                return;
            }
            Some(Ui::Grip(dock::Block::Usage)) => {
                self.usage_menu();
                return;
            }
            Some(Ui::Grip(b) | Ui::GripCorner(b)) => {
                let Some(w) = win_ref!(self) else { return };
                let (menu, commands) = menu::block_menu(&self.user.keybinds, b, w.place(b));
                self.context_commands = commands;
                let window = w.window.clone();
                menu::show_context_menu(&menu, &window);
                return;
            }
            Some(Ui::Side(_))
                if let Some(key) = win_ref!(self).and_then(|w| {
                    w.side_drags.iter().find_map(|(r, d, _)| match d {
                        sidebar::Drag::Agent(k) if r.contains(self.mouse.x, self.mouse.y) => {
                            Some(k.clone())
                        }
                        _ => None,
                    })
                }) =>
            {
                let pinned = self.ui.pinned.contains(&key);
                let others = self.link_choices(&key);
                let helpers = helpers::look::has(&self.core_infos, &key);
                let (menu, commands) =
                    menu::agent_menu(&self.user.keybinds, &key, pinned, &others, helpers);
                self.context_commands = commands;
                if let Some(w) = win_ref!(self) {
                    let window = w.window.clone();
                    menu::show_context_menu(&menu, &window);
                }
                return;
            }
            Some(Ui::Focus(id) | Ui::PaneAct(id, _) | Ui::PaneMenu(id)) => {
                let Some(w) = win!(self) else { return };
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
                    picture: None,
                };
                let (menu, commands) = menu::pane_menu(
                    &self.user.keybinds,
                    id,
                    w.layout.is_floating(id),
                    &state,
                    w.book.tabs.len(),
                );
                self.context_commands = commands;
                let window = w.window.clone();
                menu::show_context_menu(&menu, &window);
                return;
            }
            Some(Ui::Tab(TabHit::Show(tab) | TabHit::Close(tab))) => {
                let Some(w) = win!(self) else { return };
                w.show_tab(tab);
                let n = w.book.tabs_of(w.book.current_space()).len();
                let window = w.window.clone();
                self.redraw_all();
                let (menu, commands) = menu::tab_menu(&self.user.keybinds, n);
                self.context_commands = commands;
                menu::show_context_menu(&menu, &window);
                return;
            }
            Some(_) => return,
            None => {}
        }
        let Some(w) = win!(self) else { return };
        let Some((id, _)) = w.pane_at(self.mouse.x, self.mouse.y) else {
            return;
        };
        if id != w.focused {
            w.set_focus(id);
            w.window.request_redraw();
        }
        let picture = self.picture_under_mouse();
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get(&id) else { return };
        let state = menu::ContextState {
            has_selection: p.term.selection.is_some(),
            read_only: p.read_only,
            panes: w.layout.len(),
            zoomed: w.zoomed,
            picture,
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
                if !matches!(action, Action::CloseSurface) || !self.close_panel() {
                    self.perform(event_loop, &action);
                }
            }
            menu::Command::Theme(name) => {
                // Picked by hand: it no longer follows the appearance.
                self.theme_picked = true;
                self.apply_theme(name);
            }
            menu::Command::ToggleReadOnly => {
                self.perform(event_loop, &Action::ToggleReadonly);
            }
            menu::Command::File(target, op) => self.file_command(target, op),
            menu::Command::Picture(op, pane, image) => self.picture_command(op, pane, image),
            menu::Command::OpenIn(app, path) => {
                if let Err(e) = openin::open(&app, &path, &self.user.config.open_in) {
                    self.error_toast("Open In", &e);
                }
            }
            menu::Command::RenameTerminal => self.ask_title(false),
            menu::Command::RenameTab => self.ask_title(true),
            menu::Command::ToggleSecureInput => {
                self.perform(event_loop, &Action::ToggleSecureInput);
            }
            menu::Command::OpenConfigFolder => match config::ensure_starter_files() {
                Ok(_) => open_path(&config::config_dir(), false),
                Err(e) => eprintln!("ring: config folder: {e}"),
            },
            menu::Command::ShowAllOptions => {
                show_text_file("ring-config-reference.toml", config::DEFAULT_CONFIG);
            }
            menu::Command::ShowKeybinds => {
                self.perform(event_loop, &Action::KeybindHelp);
            }
            menu::Command::Setting(key, value) => {
                self.on_command_setting(&key, &value);
            }
            menu::Command::Pin(key, on) => self.pin_agent(&key, on),
            menu::Command::Link(a, b, on) => self.link_agents(&a, &b, on),
            menu::Command::Dock(b, edge) => {
                let place = match edge {
                    Some(e) => dock::Place::Edge(e),
                    // Floating where it is, in a handy size.
                    None => match win_ref!(self).and_then(|w| {
                        let r = w.arranged().rect(b)?;
                        let win = Self::win_rect(w);
                        let r = Rect {
                            w: r.w.min(win.w * 2 / 5).max(r.w.min(win.w / 4)),
                            h: r.h.min(win.h * 7 / 10),
                            x: r.x + win.w / 20,
                            y: r.y + win.h / 20,
                        };
                        Some(dock::Frac::of(r, win))
                    }) {
                        Some(f) => dock::Place::Float(f),
                        None => return,
                    },
                };
                self.ui.set_place(b, place);
                self.apply_places();
                self.save_ui();
                self.redraw_all();
            }
            menu::Command::DockReset(b) => {
                self.ui.set_place(b, b.default_place());
                self.apply_places();
                self.save_ui();
                self.redraw_all();
            }
            menu::Command::PaneToTab(id) => {
                if win_ref!(self).is_some_and(|w| w.layout.panes().contains(&id)) {
                    self.pane_to_tab(id, None);
                }
            }
            menu::Command::PaneToWindow(id) => {
                if win_ref!(self).is_some_and(|w| w.layout.panes().contains(&id)) {
                    self.pane_to_window(event_loop, id);
                }
            }
        }
    }

    /// An agent dragged along the usage bar was let go: it takes the
    /// place of the agent under the mouse (before it in its left half),
    /// and `usage_order` is saved.
    fn drop_usage_item(&mut self, id: &'static str) {
        let Some(w) = win_ref!(self) else { return };
        let x = self.mouse.x as usize;
        let items: Vec<(Rect, &'static str)> = w
            .hits
            .iter()
            .filter_map(|(r, u)| match u {
                Ui::UsageItem(i) => Some((*r, *i)),
                _ => None,
            })
            .collect();
        let shown = usage::shown(&self.user.config);
        let Some(to) = usage_drop_index(&items, &shown, id, x) else {
            return;
        };
        // `to` counts the shown agents; hidden ones keep their places
        // after the shown one it lands before.
        let order = usage::order(&self.user.config.usage_order);
        let mut rest: Vec<&str> = shown.iter().copied().filter(|i| *i != id).collect();
        rest.insert(to.min(rest.len()), id);
        let mut full: Vec<&str> = Vec::new();
        let mut it = rest.iter();
        for a in &order {
            if shown.contains(a) {
                if let Some(n) = it.next() {
                    full.push(n);
                }
            } else {
                full.push(a);
            }
        }
        let text = full.join(" ");
        if text == self.user.config.usage_order {
            return;
        }
        self.on_command_setting("usage_order", &format!("{text:?}"));
    }

    /// Writes one setting to config.toml and applies it (false: it
    /// couldn't be saved, a toast says why).
    fn on_command_setting(&mut self, key: &str, value: &str) -> bool {
        if let Err(e) = settings::save(key, value) {
            self.error_toast("Couldn't save the setting", &e);
            return false;
        }
        self.reload_config();
        self.redraw_all();
        true
    }

    /// The usage bar's menu at the mouse.
    fn usage_menu(&mut self) {
        let Some(w) = win_ref!(self) else { return };
        let c = &self.user.config;
        let st = menu::UsageState {
            agents: usage::order(&c.usage_order)
                .into_iter()
                .map(|id| {
                    (
                        settings::usage_key(id),
                        usage_title(id),
                        usage::picked(c, id),
                    )
                })
                .collect(),
            five_hour: c.usage_five_hour,
            week: c.usage_week,
            resets: c.usage_resets,
            meters: c.usage_style != "text",
            at: w.place(dock::Block::Usage),
        };
        let (menu, commands) = menu::usage_menu(&self.user.keybinds, &st);
        self.context_commands = commands;
        let window = w.window.clone();
        menu::show_context_menu(&menu, &window);
    }

    /// Asks for a new title in a small dialog (off the main thread, so the
    /// terminal keeps running), then sends it back as UserEvent::SetTitle.
    /// `window`: the tab/window title instead of the pane's.
    /// Asks for this space's name in the palette.
    fn ask_space_name(&mut self) {
        let Some(w) = win!(self) else { return };
        let sid = w.book.current_space();
        let current = w
            .book
            .space(sid)
            .and_then(|s| s.name.clone())
            .unwrap_or_default();
        {
            w.popup = None;
            w.palette = Some(palette::Palette::asking(
                "Space name (empty = its folder)".into(),
                current,
                palette::Answer::SpaceName,
            ));
            w.window.request_redraw();
        }
    }

    /// Asks a just-made space's name, its folder's name typed in already.
    fn ask_space_name_as(&mut self, title: &str) {
        let Some(w) = win!(self) else { return };
        let label = w.space_label(w.book.current_space());
        w.popup = None;
        w.palette = Some(palette::Palette::asking(
            format!("{title} (empty = its folder)"),
            label,
            palette::Answer::SpaceName,
        ));
        w.window.request_redraw();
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
        w.popup = None;
        w.palette = Some(palette::Palette::asking(
            label.into(),
            current,
            palette::Answer::Title { pane: id, window },
        ));
        w.window.request_redraw();
    }

    /// Folder of the active window's current space.
    fn space_folder(&self) -> Option<PathBuf> {
        let w = win_ref!(self)?;
        w.space_cwd(w.book.current_space())
    }

    /// A toast saying something went wrong.
    fn error_toast(&mut self, title: &str, err: &str) {
        let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or(err);
        self.push_toast(title.to_string(), first.trim().to_string(), "error", None);
    }

    /// Opens `path` as a new space of the active window (grouped under
    /// `parent`), named `name`.
    fn open_space_at(
        &mut self,
        path: PathBuf,
        name: Option<String>,
        parent: Option<workspace::SpaceId>,
    ) {
        let (cols, rows) = {
            let Some(w) = win_ref!(self) else { return };
            let area = w.area();
            w.renderer.grid_size(area.w, area.h)
        };
        self.local_next = true;
        let made = self.pane_or_shell(cols, rows, path.clone(), None);
        self.local_next = false;
        let (id, pane) = match made {
            Ok(p) => p,
            Err(e) => {
                self.error_toast("Couldn't open the folder", &e);
                return;
            }
        };
        let Some(w) = win!(self) else { return };
        w.panes.insert(id, pane);
        let tid = match parent.filter(|p| w.book.space(*p).is_some()) {
            Some(p) => w.book.insert_space_under(p, name, TabState::new(id)).1,
            None => w.book.insert_space(name, TabState::new(id)).1,
        };
        if let Some(space) = w.book.tab(tid).map(|t| t.space)
            && let Some(space) = w.book.space_mut(space)
        {
            space.dir = Some(path);
        }
        w.show_tab(tid);
        self.redraw_all();
    }

    /// Shows the space already in `path` (a worktree), or opens one there
    /// grouped under the current space.
    fn show_folder_space(&mut self, path: PathBuf) {
        let Some(w) = win!(self) else { return };
        let there = w
            .book
            .spaces
            .iter()
            .map(|s| s.id)
            .find(|s| w.space_cwd(*s).is_some_and(|c| c.starts_with(&path)));
        if let Some(sid) = there {
            if let Some(t) = w.book.space_tab(sid) {
                w.show_tab(t);
            }
            self.redraw_all();
            return;
        }
        let parent = w.book.current_space();
        let parent = w
            .book
            .space(parent)
            .and_then(|s| s.parent)
            .unwrap_or(parent);
        let name = sidebar::git_branch(&path);
        self.open_space_at(path, name, Some(parent));
    }

    /// Core terminals in the BACKGROUND list: in no window, not agents.
    fn background_ids(&self) -> Vec<String> {
        let shown: std::collections::HashSet<&str> = self
            .open_windows()
            .flat_map(|(_, w)| w.panes.values())
            .filter_map(|p| p.pty.core_id())
            .collect();
        self.core_infos
            .iter()
            .filter(|i| !shown.contains(i.id.as_str()))
            .filter(|i| i.status.as_ref().is_none_or(|s| s.state == "idle"))
            .map(|i| i.id.clone())
            .collect()
    }

    /// Ends these core terminals' programs and removes them.
    fn stop_terminals(&mut self, ids: &[String]) {
        let client = match self.core_client() {
            Ok(c) => c,
            Err(e) => {
                self.error_toast("Couldn't reach the core", &e);
                return;
            }
        };
        for t in ids {
            if let Err(e) = client.call(daemon::proto::Op::Rm {
                t: t.clone(),
                from: None,
            }) {
                self.error_toast(&format!("Couldn't stop {t}"), &e.message);
            }
        }
        self.core_infos.retain(|i| !ids.contains(&i.id));
        self.on_core_event(&serde_json::Value::Null);
        self.redraw_all();
    }

    /// Shows the active window's space on SSH machine `target`, or opens
    /// one (adding the machine to the config if it is new).
    fn show_machine_space(&mut self, target: &str) {
        if !machines::valid(target) {
            self.error_toast(
                "Not an SSH target",
                &format!("`{target}`: use user@host or a Host name"),
            );
            return;
        }
        if !self.user.config.machines.iter().any(|m| m == target) {
            let mut list = self.user.config.machines.clone();
            list.push(target.to_string());
            if let Err(e) = settings::save("machines", &machines::toml_list(&list)) {
                self.error_toast("Couldn't save machines", &e);
            }
            self.reload_config();
        }
        let Some(w) = win!(self) else { return };
        let there = w
            .book
            .spaces
            .iter()
            .find(|s| s.machine.as_deref() == Some(target))
            .map(|s| s.id);
        if let Some(sid) = there {
            if let Some(t) = w.book.space_tab(sid) {
                w.show_tab(t);
            }
            self.redraw_all();
            return;
        }
        let home = self.user.config.start_dir();
        self.machine_next = Some(target.to_string());
        self.open_space_at(home, Some(machines::label(target)), None);
        self.machine_next = None;
        if let Some(w) = win!(self) {
            let sid = w.book.current_space();
            if let Some(s) = w.book.space_mut(sid) {
                s.machine = Some(target.to_string());
            }
        }
        self.redraw_all();
    }

    /// The repo's worktrees in the Go To list.
    fn pick_worktree(&mut self) -> bool {
        if win_ref!(self)
            .and_then(|w| w.book.space(w.book.current_space()))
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
        let list = match worktree::list(&dir) {
            Ok(l) => l,
            Err(e) => {
                self.error_toast("Not a git repository", &e);
                return false;
            }
        };
        let places = list
            .into_iter()
            .map(|wt| palette::Place {
                tab: None,
                title: format!(
                    "{} {}",
                    if wt.main { "◆" } else { "⎇" },
                    wt.branch.clone().unwrap_or_else(|| "(detached)".into())
                ),
                detail: wt.path.to_string_lossy().into_owned(),
                to: sidebar::Click::Folder(wt.path.to_string_lossy().into_owned()),
                icon: None,
            })
            .collect();
        let Some(w) = win!(self) else { return false };
        w.popup = None;
        w.palette = Some(palette::Palette::goto(places));
        w.window.request_redraw();
        true
    }

    /// Closes every tab of space `sid` in window `wid`.
    fn close_space(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        sid: workspace::SpaceId,
        undoable: bool,
    ) {
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        if let Some(id) = w.book.space_mut(sid).and_then(|s| s.asleep.take())
            && let Err(e) = archive::remove_in(&archive::sleeping(), &id)
        {
            eprintln!("ring: {e}");
        }
        for t in w.book.tabs_of(sid) {
            self.close_tab(event_loop, wid, t, undoable, false);
        }
        self.redraw_all();
    }

    /// The text typed for a palette question.
    fn answer(&mut self, then: palette::Answer, text: String) {
        let text = text.trim().to_string();
        let value = (!text.is_empty()).then_some(text);
        let event = match then {
            palette::Answer::WorkspaceNote(sid) => {
                self.write_checkpoint(sid, None, Some(value.as_deref().unwrap_or("")));
                return;
            }
            palette::Answer::Commit(sid) => {
                if let Some(message) = value {
                    self.confirm_git_commit(sid, message);
                }
                return;
            }
            palette::Answer::Files(action) => {
                self.files_answer(action, value.as_deref().unwrap_or(""));
                return;
            }
            palette::Answer::Title { pane, window } => UserEvent::SetTitle(pane, window, value),
            palette::Answer::SpaceName => match self.active {
                Some(id) => UserEvent::SetSpaceName(id, value),
                None => return,
            },
            palette::Answer::Setting(key) => {
                return self.type_setting(key, value.unwrap_or_default());
            }
            palette::Answer::PresetName => {
                if let Some(name) = value {
                    self.save_space_preset(&name);
                }
                return;
            }
        };
        let _ = self.proxy.send_event(event);
    }

    /// (Re)starts the tab row's status command for the current config.
    fn start_status_command(&mut self) {
        use std::sync::atomic::Ordering;
        let generation = self.status_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.status_command.clear();
        let cfg = &self.user.config;
        if cfg.tab_bar_command.trim().is_empty() || !cfg.tab_bar_status.contains("command") {
            return;
        }
        let proxy = self.proxy.clone();
        let current = self.status_gen.clone();
        tabstatus::spawn_runner(
            cfg.tab_bar_command.clone(),
            cfg.tab_bar_command_interval,
            move |text| {
                current.load(Ordering::SeqCst) == generation
                    && proxy
                        .send_event(UserEvent::StatusText(generation, text))
                        .is_ok()
            },
        );
    }

    /// Which agents the usage poller reads (none when the bar is off).
    fn set_usage_wanted(&self) {
        let ids: Vec<String> = usage::shown(&self.user.config)
            .into_iter()
            .map(String::from)
            .collect();
        if let Ok(mut w) = self.usage_wanted.lock() {
            *w = ids;
        }
    }

    /// Shows theme `name` in every window (this session; the config file
    /// is untouched).
    fn apply_theme(&mut self, name: String) {
        let dir = config::config_dir();
        self.user.theme = config::theme_with_overrides(&dir, &self.user.config, &name);
        self.theme_name = name;
        if let Some(bar) = &self.menu_bar {
            bar.set_theme(&self.theme_name);
        }
        let glass = self.glass_wanted();
        for w in self.wins.values() {
            set_window_look(
                &w.window,
                &self.user.config,
                &self.user.theme,
                self.opaque_override,
                glass,
            );
            w.window.request_redraw();
        }
    }

    /// The theme name the config picks now (a `light:…,dark:…` setting
    /// follows the macOS appearance).
    fn configured_theme(&mut self) -> String {
        let spec = &self.user.config.theme;
        let follow = self.user.config.theme_follow_system;
        let dark = config::theme_follows_system(spec, follow) && os::system_dark();
        self.dark_seen = dark;
        config::theme_for(spec, dark, follow)
    }

    fn reload_config(&mut self) {
        self.user = UserLayer::load();
        uifont::set_font(&self.user.config.font_family);
        self.theme_cards.clear();
        self.set_usage_wanted();
        self.start_status_command();
        self.palette_entries = palette::with_plugins();
        self.shortcuts = None;
        self.web_keys = Rc::default();
        self.theme_name = self.configured_theme();
        self.theme_picked = false;
        self.install_menu_bar();
        self.register_globals();
        if let Some(core) = &self.core {
            let _ = core.call(daemon::proto::Op::Reload);
        }
        self.hold_awake();
        let glass = self.glass_wanted();
        let cfg = &self.user.config;
        for w in self.wins.values_mut() {
            for p in w.panes.values_mut() {
                p.term.clear_to_scrollback = cfg.clear_to_scrollback;
                p.term.inline_images = cfg.inline_images;
                p.term.set_scrollback_limit(cfg.scrollback_lines);
            }
            set_window_look(
                &w.window,
                cfg,
                &self.user.theme,
                self.opaque_override,
                glass,
            );
            match make_renderer(cfg, w.window.scale_factor() as f32) {
                Ok(r) => w.renderer = r,
                Err(e) => eprintln!("ring: reload font: {e}"),
            }
            w.relayout();
        }
        // Sidebar, tab row, headers and usage bar: a reload from the file
        // (Cmd+Shift+,) changes them as Settings does.
        self.apply_window_settings();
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
        let (x, y) = (self.mouse.x - rect.x as f64, self.mouse.y - rect.y as f64);
        let (cols, rows) = (p.term.cols(), p.term.rows());
        Some(match w.renderer.app_metrics(&p.term) {
            Some((m, _)) => m.cell_at(x, y, cols, rows),
            None => w.renderer.cell_at(x, y, cols, rows),
        })
    }

    /// The link under the mouse: pane, where it is, URL.
    fn url_under_mouse(&self) -> Option<(PaneId, Span, String)> {
        let w = win_ref!(self)?;
        let (id, _) = w.pane_at(self.mouse.x, self.mouse.y)?;
        let point = self.point_in(id)?;
        let p = w.panes.get(&id)?;
        if let Some((url, span)) = search::url_at(&p.term, point) {
            return Some((id, span, url));
        }
        // A file path (Ghostty's link: open it with its app).
        let cwd = Self::pane_cwd(p);
        let home = dirs::home_dir().unwrap_or_default();
        let (path, span) = search::path_at(&p.term, point, cwd.as_deref(), &home, &|f| f.exists())?;
        Some((id, span, path))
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

    /// Sends the wheel in pixels to a program that asked for it (mode
    /// 7503 with mouse reporting on), so it can scroll smoothly. `line` is
    /// the pixels of one wheel notch line.
    fn pixel_wheel(&mut self, id: PaneId, delta: MouseScrollDelta, line: f64, speed: f64) -> bool {
        if !self.user.config.mouse_reporting || self.modifiers.shift_key() {
            return false;
        }
        let wanted = win_ref!(self)
            .and_then(|w| w.panes.get(&id))
            .is_some_and(|p| p.term.pixel_wheel && p.term.mouse_mode != MouseMode::Off);
        if !wanted {
            return false;
        }
        // winit: positive = content moves down (wheel up); reports use the
        // scroll direction, positive = down.
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (-x as f64 * 3.0 * line, -y as f64 * 3.0 * line),
            MouseScrollDelta::PixelDelta(p) => (-p.x * speed, -p.y * speed),
        };
        self.wheel_px.0 += dx;
        self.wheel_px.1 += dy;
        let (wx, wy) = (self.wheel_px.0.trunc(), self.wheel_px.1.trunc());
        self.wheel_px.0 -= wx;
        self.wheel_px.1 -= wy;
        let Some((col, row)) = self.cell_in(id) else {
            return true;
        };
        let mods = input::mods_bits(self.modifiers);
        let bytes = input::encode_pixel_wheel(wx as i64, wy as i64, col, row, mods);
        if !bytes.is_empty()
            && let Some(p) = win!(self).and_then(|w| w.panes.get_mut(&id))
        {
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
        // Around a page there is no text to select.
        if w.panes.get(&id).is_some_and(|p| p.term.web.is_some()) {
            w.window.request_redraw();
            return;
        }
        if w.panes.get(&id).is_some_and(|p| p.term.chat.is_some()) {
            self.chat_mouse_press(id);
            return;
        }
        // Cmd+click opens a link.
        if self.modifiers.super_key()
            && self.user.config.link_url
            && let Some((_, _, url)) = self.url_under_mouse()
        {
            if let Err(e) = os::open_command().arg(&url).spawn() {
                eprintln!("ring: open {url}: {e}");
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
        let Some((caret, _)) = self.sel_point(id, SelectBy::Cell) else {
            return;
        };
        // Shift+click extends the selection to here (and keeps dragging),
        // from its end farther from the click.
        if self.modifiers.shift_key()
            && let Some(w) = win_ref!(self)
            && let Some(sel) = w.panes.get(&id).and_then(|p| p.term.selection)
        {
            let (s, e) = sel.ordered();
            let anchor = if point >= s {
                s
            } else {
                Point {
                    col: e.col + 1,
                    ..e
                }
            };
            self.drag = Some((id, anchor));
            self.sel_move = false;
            self.sel_by = SelectBy::Cell;
            self.sel_block = sel.block;
            self.update_drag_selection();
            return;
        }
        let now = Instant::now();
        let cell = (point.line, point.col);
        let count = match self.last_click {
            Some(c) if c.pane == id && c.cell == cell && now - c.at < multi_click() => {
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
        // The press starts a drag in every case: a double click then grows
        // by words, a triple click by lines, as in macOS text.
        let separators = self.user.config.word_separators.clone();
        self.sel_by = match count {
            1 => SelectBy::Cell,
            2 => SelectBy::Word,
            _ => SelectBy::Line,
        };
        self.sel_block = count == 1 && self.modifiers.alt_key();
        self.sel_move = count == 1
            && !self.modifiers.control_key()
            && !self.modifiers.super_key()
            && !self.modifiers.shift_key();
        self.drag = Some((id, if count == 1 { caret } else { point }));
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        p.term.selection = match count {
            1 => None,
            _ => p
                .term
                .drag_selection(point, point, self.sel_by, &separators, false),
        };
        w.window.request_redraw();
    }

    /// The point under the mouse in `pane` for a selection growing by `by`
    /// (a caret between cells for `Cell`, else a cell), clamped to the
    /// pane; and which way the view should scroll when the mouse is above
    /// (+1, toward history) or below (-1) the pane.
    fn sel_point(&self, pane: PaneId, by: SelectBy) -> Option<(Point, isize)> {
        let w = win_ref!(self)?;
        let rect = w.rect_of(pane)?;
        let p = w.panes.get(&pane)?;
        let (cols, rows) = (p.term.cols(), p.term.rows());
        let (cw, ch, pad) = w.renderer.cell_of(&p.term);
        let (cw, ch, pad) = (cw as f64, ch as f64, pad as f64);
        let x = (self.mouse.x - rect.x as f64 - pad) / cw;
        let y = (self.mouse.y - rect.y as f64 - pad) / ch;
        let dir = if y < 0.0 {
            1
        } else if y >= rows as f64 {
            -1
        } else {
            0
        };
        let row = (y.max(0.0) as usize).min(rows - 1);
        let col = match by {
            SelectBy::Cell => (x.max(0.0).round() as usize).min(cols),
            _ => (x.max(0.0) as usize).min(cols - 1),
        };
        Some((
            Point {
                line: p.term.view_to_line(row),
                col,
            },
            dir,
        ))
    }

    /// Sets the dragged selection from its anchor to the mouse. Returns
    /// which way to autoscroll (0: the mouse is over the pane).
    fn update_drag_selection(&mut self) -> isize {
        let Some((id, anchor)) = self.drag else {
            return 0;
        };
        let by = self.sel_by;
        let Some((head, dir)) = self.sel_point(id, by) else {
            return 0;
        };
        let separators = self.user.config.word_separators.clone();
        let block = self.sel_block;
        let Some(w) = win!(self) else { return 0 };
        if let Some(p) = w.panes.get_mut(&id) {
            p.term.selection = p.term.drag_selection(anchor, head, by, &separators, block);
        }
        w.window.request_redraw();
        dir
    }

    /// Middle and right buttons when an app has the mouse. True if sent.
    /// What Ringmaster drew under the mouse in the active window (the topmost
    /// thing), if anything.
    fn ui_hit(&self) -> Option<(Rect, Ui)> {
        let w = win_ref!(self)?;
        w.hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(self.mouse.x, self.mouse.y))
            .filter(|(_, ui)| !matches!(ui, Ui::Float(_)))
            .cloned()
    }

    /// Opens core terminal `t` (one no window shows) as a tab of the space
    /// for its folder: the space whose folder holds it (the closest), else
    /// a new space there. Agents live in spaces, like every terminal.
    fn open_terminal_in_space(
        &mut self,
        event_loop: &ActiveEventLoop,
        t: &str,
    ) -> Result<(), String> {
        let info = self
            .core_infos
            .iter()
            .find(|i| i.id == t)
            .ok_or_else(|| format!("no terminal {t}"))?;
        let folder = PathBuf::from(info.where_.clone().unwrap_or_else(|| info.cwd.clone()));
        if win_ref!(self).is_none() {
            self.attach_next = Some(t.to_string());
            let opened = self.open_window(event_loop, folder, None);
            self.attach_next = None;
            return opened.map(|_| ());
        }
        let w = win!(self).ok_or("no window")?;
        // The space whose folder is the deepest one holding `folder`.
        let space = (!w.empty)
            .then(|| {
                w.book
                    .spaces
                    .iter()
                    .filter_map(|s| Some((s.id, w.space_cwd(s.id)?)))
                    .filter(|(_, d)| folder.starts_with(d))
                    .max_by_key(|(_, d)| d.components().count())
                    .map(|(id, _)| id)
            })
            .flatten();
        if let Some(sid) = space
            && let Some(tab) = w.book.space_tab(sid)
        {
            w.show_tab(tab);
        }
        self.new_tab(folder, Some(t.to_string()), space.is_none())?;
        self.redraw_all();
        Ok(())
    }

    /// Shows core terminal `t` over the active window's tab (peek). A
    /// second peek replaces the first.
    fn peek_terminal(&mut self, t: &str) -> Result<(), String> {
        let (cols, rows) = {
            let w = win!(self).ok_or("no window")?;
            w.close_peek();
            let r = w.peek_rect();
            let head = w.renderer.ui_h + w.renderer.ui_h / 2;
            w.renderer.grid_size(r.w, r.h.saturating_sub(head))
        };
        let cwd = self.user.config.start_dir();
        let (id, pane) = self.open_pane(cols, rows, cwd, Some(t.to_string()))?;
        let w = win!(self).ok_or("no window")?;
        if let Some(p) = w.panes.get_mut(&w.focused) {
            send_focus(p, false);
        }
        w.panes.insert(id, pane);
        w.peek_prev = w.focused;
        w.peek = Some(id);
        w.focused = id;
        w.relayout();
        w.update_title();
        w.window.request_redraw();
        Ok(())
    }

    /// The peeked terminal becomes a tab of this window.
    fn keep_peek(&mut self) {
        let Some(w) = win!(self) else { return };
        let Some((id, pane)) = w.end_peek() else {
            return;
        };
        self.add_tab(id, pane, false);
        self.redraw_all();
    }

    /// A click on a panel row: a folder opens or closes, a file or change
    /// shows over the tab (its diff, or the file in `less`).
    fn panel_click(&mut self, kind: panels::Kind, i: usize) {
        let Some(w) = win!(self) else { return };
        let sid = w.book.current_space();
        let Some(view) = w.panel_slot(kind).as_mut() else {
            return;
        };
        let Some(row) = view.rows.get(i).cloned() else {
            return;
        };
        if kind == panels::Kind::Files {
            view.selected = i;
        }
        if row.dir && kind == panels::Kind::Changes {
            // Its buttons and rows are for this repository; again: for all.
            let path = Some(row.path).filter(|p| view.repo.as_ref() != Some(p));
            view.repo = path;
            view.scroll = 0;
            w.refresh_panels();
            return;
        }
        if row.dir {
            if let Some(browser) = view.browsers.get_mut(&sid).filter(|b| !b.filter.is_empty()) {
                if let Err(e) = browser.visit(&row.path) {
                    self.error_toast("Files", &e);
                    return;
                }
                w.refresh_panels();
                return;
            }
            view.selected = i;
            view.keyboard = kind == panels::Kind::Files;
            if !view.open.remove(&row.path) {
                view.open.insert(row.path.clone());
            }
            w.refresh_panels();
            return;
        }
        let repo = view.repo_of(&row.path).map(|r| r.path.clone());
        let cwd = repo
            .or_else(|| view.root.clone())
            .unwrap_or_else(|| self.user.config.start_dir());
        if kind == panels::Kind::Files {
            view.keyboard = false;
            self.open_editor_at(&row.path.to_string_lossy(), row.line);
            return;
        }
        if row.mark == "U" {
            return self.review_conflicts(Some(&row.path));
        }
        if let Err(e) = self.review("", Some(&row.path), cwd, true) {
            self.error_toast("Couldn't show it", &e);
        }
    }

    /// Runs `cmd` in the core and shows it over the tab (peek); it goes
    /// away when the command ends.
    fn peek_command(&mut self, cmd: &str, cwd: PathBuf, name: &str) -> Result<(), String> {
        let spec = daemon::server::default_spec(&self.user, &[cmd.to_string()], cwd.clone());
        let started = self.core_client().and_then(|c| {
            c.call(daemon::proto::Op::Run(daemon::proto::Run {
                spec: Some(spec),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                name: Some(name.to_string()),
                window: true,
                notify: false,
                rm: true,
                ..Default::default()
            }))
            .map_err(|e| e.message)
        })?;
        let t = started["id"].as_str().unwrap_or_default().to_string();
        self.peek_terminal(&t)
    }

    /// The settings, with what can be picked on this Mac (built when the
    /// screen opens).
    fn settings_sections(&self) -> Vec<settings::Section> {
        let dir = config::config_dir();
        // Fonts and sounds on this Mac: looked up once.
        let (system_fonts, sounds) = self
            .pick_lists
            .get_or_init(|| (engine::fonts::list_monospace(), sound::system_sounds()));
        let fonts = settings::font_choices(system_fonts, &self.user.config.font_family);
        let mut sections = settings::sections(config::list_themes(&dir), fonts, sounds.clone());
        settings::sort_usage_rows(&mut sections, &self.user.config.usage_order);
        let items = sections.iter_mut().flat_map(|s| &mut s.items);
        if let Some(i) = items.into_iter().find(|i| i.key == "dictation_language") {
            i.kind = settings::Kind::Choice(self.dictation_choices());
        }
        sections
    }

    /// A template's agent in a new tab: the core starts its command and
    /// sends its role once the agent is ready (like `ring run <name>`).
    fn start_template(&mut self, name: &str) -> Result<(), String> {
        let t = match daemon::templates::load(name) {
            Some(Ok(t)) => t,
            Some(Err(e)) => return Err(format!("{name}: {e}")),
            None => return Err(format!("no template {name}")),
        };
        let cwd = if win_ref!(self).is_some_and(|w| !w.empty) {
            self.inherited_cwd(self.user.config.tab_inherit_cwd)
        } else {
            self.user.config.start_dir()
        };
        let space = win_ref!(self).is_none_or(|w| w.empty);
        let first = daemon::templates::first_message(&t, "");
        let run = daemon::proto::Run {
            argv: vec![t.command.clone()],
            task: (!first.trim().is_empty()).then_some(first),
            ready_quiet: t.ready_quiet,
            submit: t.submit.clone(),
            paste_gap_ms: t.paste_gap_ms,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            name: Some(t.name.clone()),
            window: true,
            notify: false,
            // The tab shows the agent while it gets ready.
            answer_now: true,
            ..Default::default()
        };
        // On a thread: a core from before `answer_now` answers only once
        // the agent is ready, and the window must not wait for it.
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
            let _ = proxy.send_event(UserEvent::TemplateStarted(id, wid, cwd, space));
        });
        Ok(())
    }

    /// A template's agent runs in the core: show it as a tab.
    fn template_started(
        &mut self,
        id: Result<String, String>,
        wid: Option<WindowId>,
        cwd: PathBuf,
        space: bool,
    ) {
        let id = match id {
            Ok(id) => id,
            Err(e) => return self.error_toast("Couldn't start the template", &e),
        };
        if let Some(wid) = wid.filter(|w| self.wins.contains_key(w)) {
            self.active = Some(wid);
        }
        if let Err(e) = self.new_tab(cwd, Some(id), space) {
            self.error_toast("Couldn't show the template's agent", &e);
        }
        self.redraw_all();
    }

    /// Asks GitHub for a newer release on a thread (`manual`: the user
    /// asked, so "up to date" and errors are said too).
    fn check_updates(&mut self, manual: bool) {
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let found = update::fetch_latest()
                .map(|r| update::is_newer(&r.version, env!("CARGO_PKG_VERSION")).then_some(r));
            let _ = proxy.send_event(UserEvent::UpdateChecked(found, manual));
        });
    }

    fn update_checked(&mut self, found: Result<Option<update::Release>, String>, manual: bool) {
        self.update_busy = false;
        // A toast in the front window; in the background a notification
        // (a toast would be gone before anyone saw it).
        let in_front = self.wins.values().any(|w| w.has_focus);
        let current = env!("CARGO_PKG_VERSION");
        match found {
            Ok(Some(r)) => {
                let told = self.update_told.as_ref() == Some(&r.version);
                let title = format!("Ringmaster {} is available", r.version);
                if in_front && (manual || !told) {
                    self.push_toast(
                        title,
                        format!("You have {current}. Click to update and restart"),
                        "blocked",
                        None,
                    );
                    if let Some(t) = self.toasts.first_mut() {
                        t.action = Some(Action::InstallUpdate);
                    }
                    self.update_told = Some(r.version.clone());
                } else if !in_front && (manual || !told) {
                    notify(
                        &title,
                        "Choose Check for Updates in the Ringmaster menu to install it",
                    );
                    self.update_told = Some(r.version.clone());
                }
                self.update = Some(r);
            }
            Ok(None) if manual => {
                let title = "Ringmaster is up to date";
                let body = format!("Version {current} is the newest");
                if in_front {
                    self.push_toast(title.into(), body, "done", None);
                } else {
                    notify(title, &body);
                }
            }
            Ok(None) => {}
            Err(e) if manual => self.error_toast("Couldn't check for updates", &e),
            Err(e) => eprintln!("ring: update check: {e}"),
        }
    }

    /// Downloads the newer release and puts it in place of Ringmaster.app
    /// (on a thread); `update_installed` restarts.
    fn install_update(&mut self) {
        let Some(release) = self.update.clone() else {
            self.check_updates(true);
            return;
        };
        #[cfg(not(target_os = "macos"))]
        let found: Option<PathBuf> = None;
        #[cfg(target_os = "macos")]
        let found = update::app_bundle();
        let Some(app) = found else {
            self.error_toast(
                "Can't update this copy",
                if cfg!(target_os = "macos") {
                    "It doesn't run from Ringmaster.app (built from source): pull and build instead"
                } else {
                    "Install the new package from GitHub Releases (or update it with your package manager)"
                },
            );
            return;
        };
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        self.push_toast(
            format!("Downloading Ringmaster {}…", release.version),
            "It restarts when it's ready; terminals keep running".into(),
            "working",
            None,
        );
        let work = session::state_dir().join(format!("update-{}", release.version));
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let done = update::install(&release, &app, &work);
            let _ = proxy.send_event(UserEvent::UpdateInstalled(done));
        });
    }

    fn update_installed(&mut self, event_loop: &ActiveEventLoop, done: Result<(), String>) {
        self.update_busy = false;
        if let Err(e) = done {
            self.error_toast("Couldn't update Ringmaster", &e);
            return;
        }
        let Some(app) = update::app_bundle() else {
            return;
        };
        // Quit like Cmd+Q (the session is saved, core terminals keep
        // running), and the new app starts once this one is gone.
        if let Err(e) = update::relaunch_after(std::process::id(), &app) {
            self.error_toast("Updated, but couldn't restart", &e);
            return;
        }
        self.perform(event_loop, &Action::Quit);
    }

    /// Window `wid` shows the Themes section of Settings.
    fn settings_gallery(&self, wid: WindowId) -> bool {
        self.settings_shows(wid, settings::GALLERY)
    }

    /// Window `wid` shows the Settings section titled `title`.
    fn settings_shows(&self, wid: WindowId, title: &str) -> bool {
        let Some((section, _)) = self.wins.get(&wid).and_then(|w| w.settings) else {
            return false;
        };
        settings::sections(Vec::new(), Vec::new(), Vec::new())
            .get(section)
            .is_some_and(|s| s.title == title)
    }

    /// Keys in the Commands section: arrows pick a command, Enter edits
    /// it, Backspace deletes it (after asking), N makes a new one.
    fn commands_key(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        event: &KeyEvent,
    ) -> bool {
        use winit::keyboard::NamedKey;
        let commands = quickcmd::load();
        let Some((_, row)) = self.wins.get_mut(&wid).and_then(|w| w.settings.as_mut()) else {
            return false;
        };
        let last = commands.len().saturating_sub(1);
        *row = (*row).min(last);
        let name = commands.get(*row).map(|c| c.name.clone());
        let action = match &event.logical_key {
            Key::Named(NamedKey::ArrowDown) => {
                *row = (*row + 1).min(last);
                None
            }
            Key::Named(NamedKey::ArrowUp) => {
                *row = row.saturating_sub(1);
                None
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => name.map(Action::EditCommand),
            Key::Named(NamedKey::Backspace | NamedKey::Delete) => name.map(Action::DeleteCommand),
            Key::Character(c) if c.eq_ignore_ascii_case("n") => Some(Action::NewCommand),
            _ => None,
        };
        if let Some(a) = action {
            self.perform(event_loop, &a);
        }
        self.redraw_all();
        true
    }

    fn load_theme_cards(&mut self) {
        if !self.theme_cards.is_empty() {
            return;
        }
        let dir = config::config_dir();
        self.theme_cards = config::list_themes(&dir)
            .into_iter()
            .filter_map(|name| {
                let theme = config::load_theme(&dir, &name).ok()?;
                Some((name, theme))
            })
            .collect();
    }

    /// Where a section's selection starts: the theme in use in the
    /// gallery, else the first row.
    fn settings_first_row(&mut self, wid: WindowId) -> usize {
        if !self.settings_gallery(wid) {
            return 0;
        }
        self.load_theme_cards();
        let current = &self.theme_name;
        self.theme_cards
            .iter()
            .position(|(n, _)| n == current)
            .unwrap_or(0)
    }

    /// A theme picked by hand shows even when it isn't the half of its pair
    /// that Match Light and Dark Mode would take now: following stops (it
    /// once stayed dark after picking ringmaster-light in Dark Mode).
    fn theme_chosen(&mut self, name: &str) {
        let follow = self.user.config.theme_follow_system;
        if !config::pick_stops_following(name, follow, os::system_dark()) {
            return;
        }
        if let Err(e) = settings::save("theme_follow_system", "false") {
            eprintln!("ring: settings: {e}");
            return;
        }
        self.push_toast(
            format!("Using {name}"),
            "Match Light and Dark Mode is off now; turn it on to follow macOS again.".into(),
            "done",
            None,
        );
    }

    /// Uses theme card `i`: written to config.toml like any setting.
    fn use_theme_card(&mut self, i: usize) {
        let Some((name, _)) = self.theme_cards.get(i) else {
            return;
        };
        let name = name.clone();
        if let Err(e) = settings::save("theme", &settings::theme_value(&name)) {
            eprintln!("ring: settings: {e}");
            return;
        }
        self.theme_chosen(&name);
        self.reload_config();
        self.redraw_all();
    }

    /// Changes setting `row` of `section` by `delta` steps and saves it.
    fn settings_step(&mut self, section: usize, row: usize, delta: i32) {
        let sections = self.settings_sections();
        let Some(item) = sections.get(section).and_then(|s| s.items.get(row)) else {
            return;
        };
        if let settings::Kind::Text(_) = item.kind {
            let now = settings::current(&self.user.config, item.key);
            return self.ask_setting(item.key, item.title, now);
        }
        let (key, value) = settings::change(&self.user.config, item, delta);
        if let Err(e) = settings::save(key, &value) {
            eprintln!("ring: settings: {e}");
            return;
        }
        if item.key == "theme" {
            self.theme_chosen(value.trim_matches('"'));
        }
        // Hear a sound when picking it.
        if item.key.starts_with("sound_") {
            sound::play(value.trim_matches('"'));
        }
        self.reload_config();
        self.redraw_all();
    }

    /// Moves a Usage agent row `delta` places (and the agent in the bar).
    fn settings_move(&mut self, section: usize, row: usize, delta: i32) {
        let sections = self.settings_sections();
        let Some(id) = sections
            .get(section)
            .and_then(|s| s.items.get(row))
            .and_then(|i| i.key.strip_prefix("usage:"))
        else {
            return;
        };
        let order = usage::order(&self.user.config.usage_order);
        let Some(at) = order.iter().position(|o| *o == id) else {
            return;
        };
        let to = at as i32 + delta;
        if to < 0 || to as usize >= order.len() {
            return;
        }
        let text = usage::moved(&self.user.config.usage_order, id, to as usize);
        if !self.on_command_setting("usage_order", &format!("{text:?}")) {
            return;
        }
        if let Some((_, r)) = win!(self).and_then(|w| w.settings.as_mut()) {
            *r = (row as i32 + delta) as usize;
        }
    }

    /// Settings that live in each window (sidebar, tab row, headers).
    fn apply_window_settings(&mut self) {
        let cfg = &self.user.config;
        let quick = self.quick;
        for (id, w) in self.wins.iter_mut() {
            if Some(*id) == quick {
                continue;
            }
            w.sidebar_cols = if cfg.sidebar {
                cfg.sidebar_width as usize
            } else {
                0
            };
            w.tab_bar = cfg.tab_bar != "never";
            w.tab_bar_auto = cfg.tab_bar == "auto";
            w.pane_header = HeaderMode::parse(&cfg.pane_header);
            w.usage_bar = usage_bar_on(cfg);
            w.relayout();
        }
    }

    fn settings_hit(&mut self, event_loop: &ActiveEventLoop, hit: chrome::SetHit) {
        let Some(w) = win!(self) else { return };
        let Some((section, row)) = w.settings.as_mut() else {
            return;
        };
        match hit {
            chrome::SetHit::Section(i) => {
                *section = i;
                *row = 0;
                w.shortcuts = shortcuts::Page::default();
                let wid = w.window.id();
                let first = self.settings_first_row(wid);
                if let Some((_, row)) = self.wins.get_mut(&wid).and_then(|w| w.settings.as_mut()) {
                    *row = first;
                }
            }
            chrome::SetHit::Row(i) => *row = i,
            chrome::SetHit::Theme(i) => {
                *row = i;
                self.use_theme_card(i);
            }
            chrome::SetHit::Step(i, d) => {
                *row = i;
                let s = *section;
                self.settings_step(s, i, d);
            }
            chrome::SetHit::Command(i, act) => {
                *row = i;
                let name = quickcmd::load().get(i).map(|c| c.name.clone());
                let action = match act {
                    chrome::CmdAct::Select => None,
                    chrome::CmdAct::Edit => name.map(Action::EditCommand),
                    chrome::CmdAct::Delete => name.map(Action::DeleteCommand),
                };
                if let Some(a) = action {
                    self.perform(event_loop, &a);
                }
            }
            chrome::SetHit::NewCommand => {
                self.perform(event_loop, &Action::NewCommand);
            }
            chrome::SetHit::Keys(h) => self.shortcuts_hit(h),
        }
        self.redraw_all();
    }

    /// Keys while the settings screen is open.
    fn settings_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        if self.shortcuts_key(event) {
            return true;
        }
        if self.modifiers.super_key() {
            return false;
        }
        let counts: Vec<usize> = match win_ref!(self).and_then(|w| w.settings) {
            Some(_) => self
                .settings_sections()
                .iter()
                .map(|s| s.items.len())
                .collect(),
            None => return false,
        };
        let shift = self.modifiers.shift_key();
        let Some(wid) = self.active else { return false };
        if self.settings_gallery(wid)
            && !matches!(
                event.logical_key,
                Key::Named(NamedKey::Escape | NamedKey::Tab)
            )
        {
            return self.gallery_key(wid, event);
        }
        if self.settings_shows(wid, settings::COMMANDS)
            && !matches!(
                event.logical_key,
                Key::Named(NamedKey::Escape | NamedKey::Tab)
            )
        {
            return self.commands_key(event_loop, wid, event);
        }
        let Some(w) = win!(self) else { return false };
        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            w.settings = None;
            w.window.request_redraw();
            return true;
        }
        let Some((section, row)) = w.settings.as_mut() else {
            return false;
        };
        let n = counts.get(*section).copied().unwrap_or(0);
        let mut step = None;
        // ⌥↑ ⌥↓ move a usage bar agent (its row follows).
        if self.modifiers.alt_key()
            && let Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) = &event.logical_key
        {
            let d = if *k == NamedKey::ArrowUp { -1 } else { 1 };
            let (s, r) = (*section, *row);
            self.settings_move(s, r, d);
            return true;
        }
        match &event.logical_key {
            Key::Named(NamedKey::ArrowDown) => *row = (*row + 1).min(n.saturating_sub(1)),
            Key::Named(NamedKey::ArrowUp) => *row = row.saturating_sub(1),
            Key::Named(NamedKey::Tab) => {
                let k = counts.len();
                *section = if shift {
                    (*section + k - 1) % k
                } else {
                    (*section + 1) % k
                };
                *row = 0;
                let first = self.settings_first_row(wid);
                if let Some((_, row)) = self.wins.get_mut(&wid).and_then(|w| w.settings.as_mut()) {
                    *row = first;
                }
                self.redraw_all();
                return true;
            }
            Key::Named(NamedKey::ArrowLeft) => step = Some(-1),
            Key::Named(NamedKey::ArrowRight | NamedKey::Enter | NamedKey::Space) => step = Some(1),
            _ => {}
        }
        let (s, r) = (*section, *row);
        w.window.request_redraw();
        if let Some(d) = step {
            self.settings_step(s, r, d);
        }
        true
    }

    /// Keys in the Themes gallery: arrows move over the cards, Enter or
    /// Space uses the selected one.
    fn gallery_key(&mut self, wid: WindowId, event: &KeyEvent) -> bool {
        use winit::keyboard::NamedKey;
        self.load_theme_cards();
        let n = self.theme_cards.len();
        let cols = chrome::THEME_COLUMNS;
        let Some((_, row)) = self.wins.get_mut(&wid).and_then(|w| w.settings.as_mut()) else {
            return false;
        };
        let last = n.saturating_sub(1);
        match &event.logical_key {
            Key::Named(NamedKey::ArrowRight) => *row = (*row + 1).min(last),
            Key::Named(NamedKey::ArrowLeft) => *row = row.saturating_sub(1),
            Key::Named(NamedKey::ArrowDown) => *row = (*row + cols).min(last),
            Key::Named(NamedKey::ArrowUp) => *row = row.saturating_sub(cols),
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                let i = *row;
                self.use_theme_card(i);
            }
            _ => {}
        }
        self.redraw_all();
        true
    }

    /// Runs a click on something Ringmaster drew; `middle`: the middle button.
    fn ui_click(&mut self, event_loop: &ActiveEventLoop, ui: Ui, middle: bool) {
        match ui {
            Ui::None | Ui::GripCorner(_) => {}
            Ui::Grip(b) => {
                if b == dock::Block::Usage && !middle {
                    self.usage_menu();
                }
            }
            Ui::UsageItem(_) if middle => {}
            Ui::UsageItem(id) => {
                // Claude Code without numbers yet: its click connects it.
                if id == "claude" && !self.usage.iter().any(|(u, _)| u == id) {
                    self.perform(event_loop, &Action::ConnectAgent("claude".into()));
                } else {
                    self.usage_menu();
                }
            }
            Ui::Tab(hit) => self.tab_bar_click(event_loop, hit, middle),
            _ if middle => {}
            Ui::Side(click) => self.sidebar_click(event_loop, click),
            Ui::Act(action) => {
                self.perform(event_loop, &action);
                self.redraw_all();
            }
            Ui::NewMenu => self.show_new_menu(true),
            Ui::PopupRow(i) => {
                let a = win_ref!(self)
                    .and_then(|w| w.popup.as_ref())
                    .and_then(|p| p.action_at(i));
                self.popup_pick(event_loop, a);
            }
            Ui::PopupRemove(i) => {
                let a = win_ref!(self)
                    .and_then(|w| w.popup.as_ref())
                    .and_then(|p| p.removal_at(i));
                self.popup_pick(event_loop, a);
            }
            Ui::PopupEdit(i) => {
                let a = win_ref!(self)
                    .and_then(|w| w.popup.as_ref())
                    .and_then(|p| p.edit_at(i));
                self.popup_pick(event_loop, a);
            }
            Ui::PopupClose => self.popup_pick(event_loop, None),
            Ui::Form(h) => self.form_click(event_loop, h),
            Ui::CmdForm(h) => self.cmd_form_click(event_loop, h),
            Ui::CmdFormClose => self.close_command_form(),
            Ui::Web(id, h) => self.web_click(id, h),
            Ui::Find(id, h) => {
                let Some(w) = win!(self) else { return };
                if let Some(p) = w.panes.get_mut(&id) {
                    match h {
                        chrome::FindHit::Older => {
                            p.next_match(true);
                        }
                        chrome::FindHit::Newer => {
                            p.next_match(false);
                        }
                        chrome::FindHit::Close => p.search = None,
                        chrome::FindHit::Field => {}
                    }
                }
                w.set_focus(id);
                w.window.request_redraw();
            }
            Ui::FormClose => {
                if let Some(w) = win!(self) {
                    w.space_form = None;
                    w.window.request_redraw();
                }
            }
            Ui::Notice(i) => self.notice_button(event_loop, i),
            Ui::Float(_) => {}
            Ui::NoticeClose => {
                if let Some(w) = win!(self) {
                    w.notice = None;
                    w.window.request_redraw();
                }
            }
            Ui::PaneMenu(id) => {
                let Some(w) = win!(self) else { return };
                let Some(rect) = w
                    .hits
                    .iter()
                    .rev()
                    .find(|(_, u)| *u == Ui::PaneMenu(id))
                    .map(|(r, _)| *r)
                else {
                    return;
                };
                let Some(pane) = w.panes.get(&id) else { return };
                let agent = pane_agent(pane, &self.core_infos);
                let can = agent.as_deref().is_some_and(chat::supports);
                let shown = pane.term.chat.is_some();
                w.set_focus(id);
                let chat = (shown || can).then_some(shown);
                let floats = w.layout.is_floating(id);
                let mut entries = popup::pane_menu(id, floats, agent.is_some(), chat);
                if dictation::system::AVAILABLE {
                    let dictate = popup::Entry::item("Dictate", Action::ToggleDictation);
                    entries.push(popup::Entry {
                        symbol: Some("mic"),
                        ..dictate
                    });
                }
                let ports = self.ports_in(&[id]);
                if !ports.is_empty() {
                    entries.insert(0, popup::Entry::separator());
                }
                for port in ports.into_iter().take(5).rev() {
                    let label = format!("Open localhost:{port}");
                    let entry = popup::Entry::item(&label, Action::OpenPort(port));
                    entries.insert(
                        0,
                        popup::Entry {
                            symbol: Some("safari"),
                            ..entry
                        },
                    );
                    if cfg!(target_os = "macos") {
                        let label = format!("Open localhost:{port} in a Tab");
                        let open = Action::OpenBrowser(format!("localhost:{port}"));
                        let entry = popup::Entry {
                            symbol: Some("globe"),
                            ..popup::Entry::item(&label, open)
                        };
                        entries.insert(1, entry);
                    }
                }
                self.place_popup(entries, false, Some(rect));
            }
            Ui::PaneAct(id, action) => {
                if let Some(w) = win!(self) {
                    w.set_focus(id);
                }
                self.perform(event_loop, &action);
                self.redraw_all();
            }
            Ui::Focus(id) => {
                if let Some(w) = win!(self) {
                    w.set_focus(id);
                    w.window.request_redraw();
                }
            }
            Ui::Toast(id, part) => self.toast_click(event_loop, id, part),
            Ui::PeekKeep => self.keep_peek(),
            Ui::PaletteRow(i) => {
                if let Some(pal) = win!(self).and_then(|w| w.palette.as_mut()) {
                    pal.selected = i;
                }
                self.palette_enter(event_loop);
                self.redraw_all();
            }
            Ui::Set(hit) => self.settings_hit(event_loop, hit),
            Ui::PanelRow(kind, i) => self.panel_click(kind, i),
            Ui::GitMenu => {
                let entries = self
                    .palette_entries
                    .iter()
                    .filter(|(_, action)| {
                        matches!(
                            action,
                            Action::GitReview(_)
                                | Action::GitCommit
                                | Action::GitSync(_)
                                | Action::DraftCommit
                                | Action::ReviewChanges(_)
                                | Action::PullRequest(_)
                                | Action::ReviewConflicts
                                | Action::ResolveConflicts(None)
                        )
                    })
                    .map(|(name, action)| {
                        popup::Entry::item(name.trim_start_matches("Git: "), action.clone())
                    })
                    .collect();
                self.place_popup(entries, true, None);
            }
            Ui::Files(action) => self.files_action(action),
            Ui::SettingsClose => {
                if let Some(w) = win!(self) {
                    w.settings = None;
                    w.window.request_redraw();
                }
            }
            Ui::PaletteClose => {
                if let Some(w) = win!(self) {
                    w.close_palette();
                    w.window.request_redraw();
                }
            }
            Ui::PeekClose => {
                if let Some(w) = win!(self) {
                    w.close_peek();
                }
            }
            Ui::PeekStop => {
                // Ends the peeked program; its exit closes the peek.
                let t = win_ref!(self)
                    .and_then(|w| w.panes.get(&w.peek?))
                    .and_then(|p| p.pty.core_id())
                    .map(String::from);
                if let Some(t) = t {
                    self.stop_terminals(&[t]);
                }
            }
        }
    }

    /// A click on the tab row; `middle`: the middle button closes a tab.
    fn tab_bar_click(&mut self, event_loop: &ActiveEventLoop, hit: TabHit, middle: bool) {
        let Some(wid) = self.active else { return };
        match hit {
            TabHit::Show(t) if middle => self.close_tab_asking(event_loop, wid, t),
            TabHit::Show(t) => {
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.show_tab(t);
                }
                self.redraw_all();
            }
            TabHit::Close(t) => self.close_tab_asking(event_loop, wid, t),
            TabHit::New if !middle => {
                self.perform(event_loop, &Action::NewTab);
            }
            TabHit::New => {}
        }
    }

    /// Closes tab `t`, asking first if programs run in it: the confirm
    /// path goes through the current tab, so it is shown first.
    fn close_tab_asking(
        &mut self,
        event_loop: &ActiveEventLoop,
        wid: WindowId,
        t: workspace::TabId,
    ) {
        if let Some(w) = self.wins.get_mut(&wid) {
            w.show_tab(t);
        }
        self.perform(event_loop, &Action::CloseTab(CloseTabMode::This));
        self.redraw_all();
    }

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
        if let Some(id) = self.chat_drag.take() {
            self.chat_mouse_release(id);
            return;
        }
        if self.mouse_held == Some(mouse_button::LEFT) {
            self.report_mouse(mouse_button::LEFT, MouseAction::Release);
            self.mouse_held = None;
            return;
        }
        self.sel_scroll_at = None;
        let Some((id, anchor)) = self.drag.take() else {
            return;
        };
        // A click (no drag) in the command being typed moves the shell's
        // cursor there, like in a text field.
        if std::mem::take(&mut self.sel_move)
            && self.sel_by == SelectBy::Cell
            && self.user.config.cursor_click_to_move
            && let Some(w) = win!(self)
            && let Some(p) = w.panes.get_mut(&id)
            && p.term.selection.is_none()
            && !p.read_only
            && let Some(n) = p.term.cursor_moves_to(anchor)
            && n != 0
        {
            let key: &[u8] = match (n > 0, p.term.app_cursor) {
                (true, false) => b"\x1b[C",
                (true, true) => b"\x1bOC",
                (false, false) => b"\x1b[D",
                (false, true) => b"\x1bOD",
            };
            p.pty.write(&key.repeat(n.unsigned_abs()));
            return;
        }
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
        let grab = 4.0 * w.renderer.scale() as f64;
        // Folded: the window's edge on its side pulls it back out.
        if w.sidebar_cols == 0 && w.side_slide.is_none() && !w.bare && self.active != self.quick {
            let width = w.window.inner_size().width as f64;
            return match w.place(dock::Block::Sidebar) {
                dock::Place::Edge(dock::Edge::Left) => self.mouse.x <= grab,
                dock::Place::Edge(dock::Edge::Right) => self.mouse.x >= width - grab,
                _ => false,
            };
        }
        let Some(side) = w.sidebar_rect() else {
            return false;
        };
        let edge = match w.place(dock::Block::Sidebar) {
            dock::Place::Edge(dock::Edge::Left) => (side.x + side.w) as f64,
            dock::Place::Edge(dock::Edge::Right) => side.x as f64,
            _ => return false,
        };
        (self.mouse.x - edge).abs() <= grab && self.mouse.y >= side.y as f64
    }

    /// The split divider under the mouse: (index, vertical bar).
    fn divider_under_mouse(&self) -> Option<(usize, bool)> {
        let w = win_ref!(self)?;
        if w.zoomed || w.peek.is_some() || self.over_float(w) {
            return None;
        }
        let grab = 3.0 * w.renderer.scale() as f64;
        w.layout
            .divider_at(w.area(), self.mouse.x, self.mouse.y, grab)
    }

    /// Whether the mouse is over a floating pane (header included).
    fn over_float(&self, w: &Win) -> bool {
        !w.zoomed
            && w.frames()
                .iter()
                .any(|(id, r)| w.layout.is_floating(*id) && r.contains(self.mouse.x, self.mouse.y))
    }

    /// The floating pane whose bottom right corner is under the mouse.
    fn float_corner_under_mouse(&self) -> Option<PaneId> {
        let w = win_ref!(self)?;
        if w.zoomed || w.peek.is_some() {
            return None;
        }
        let grab = 8.0 * w.renderer.scale() as f64;
        let (x, y) = (self.mouse.x, self.mouse.y);
        w.frames().into_iter().rev().find_map(|(id, r)| {
            let (cx, cy) = ((r.x + r.w) as f64, (r.y + r.h) as f64);
            (w.layout.is_floating(id) && (x - cx).abs() <= grab && (y - cy).abs() <= grab)
                .then_some(id)
        })
    }

    /// Starts holding what a press landed on, if it can be dragged. True
    /// when its click waits for the release (it runs unless it was a drag).
    fn grab_ui(&mut self, ui: &Ui, hit: Rect) -> bool {
        let Some(w) = win_ref!(self) else {
            return false;
        };
        let (x, y) = (self.mouse.x, self.mouse.y);
        let (grab, origin, click) = match ui {
            Ui::Focus(id) => (Grab::Pane(*id), hit, None),
            Ui::Tab(TabHit::Show(t)) => (Grab::Tab(*t), hit, Some(ui.clone())),
            Ui::Grip(b) => match w.arranged().rect(*b) {
                Some(r) => (Grab::Block(*b), r, Some(ui.clone())),
                None => return false,
            },
            Ui::GripCorner(b) => (Grab::BlockCorner(*b), hit, None),
            Ui::UsageItem(id) => (Grab::Usage(id), hit, Some(ui.clone())),
            Ui::PanelRow(kind, i) => match w.panel(*kind).and_then(|v| v.rows.get(*i)) {
                Some(row) => (Grab::File(row.path.clone()), hit, Some(ui.clone())),
                None => return false,
            },
            Ui::Side(_) => match w.side_drags.iter().find(|(r, _, _)| r.contains(x, y)) {
                // A terminal under its space moves like a tab.
                Some((r, sidebar::Drag::Tab((wid, t)), _)) if *wid == w.window.id() => {
                    (Grab::Tab(*t), *r, Some(ui.clone()))
                }
                Some((_, sidebar::Drag::Tab(_), _)) => return false,
                Some((r, d, _)) => (Grab::Row(d.clone()), *r, Some(ui.clone())),
                None => return false,
            },
            _ => return false,
        };
        let waits = click.is_some() || matches!(grab, Grab::BlockCorner(_));
        self.ui_drag = Some(UiDrag {
            grab,
            start: (x, y),
            last: (x, y),
            moving: false,
            origin,
            click,
        });
        waits
    }

    /// The window as a rectangle (for block places).
    fn win_rect(w: &Win) -> Rect {
        let size = w.window.inner_size();
        Rect {
            x: 0,
            y: 0,
            w: size.width as usize,
            h: size.height as usize,
        }
    }

    /// The mouse moved while holding something: it follows the mouse and
    /// the place it would land lights up.
    fn drag_ui(&mut self) {
        let Some(mut d) = self.ui_drag.clone() else {
            return;
        };
        let (x, y) = (self.mouse.x, self.mouse.y);
        let space_hit = self.side_space_at(x, y);
        let alt = self.modifiers.alt_key();
        let lit = self.light_drop_window(&d.grab);
        let Some(w) = win!(self) else { return };
        let scale = w.renderer.scale() as f64;
        if !d.moving {
            let (dx, dy) = (x - d.start.0, y - d.start.1);
            if (dx * dx + dy * dy).sqrt() < 4.0 * scale {
                return;
            }
            d.moving = true;
            w.window.set_cursor(match d.grab {
                Grab::Corner(_) | Grab::BlockCorner(_) => CursorIcon::NwseResize,
                _ => CursorIcon::Grabbing,
            });
        }
        let (dx, dy) = (x - d.last.0, y - d.last.1);
        d.last = (x, y);
        let area = w.area();
        let win = Self::win_rect(w);
        let inside = win.contains(x, y);
        // A lifted chip under the mouse, `name` on it.
        let chip = |w: &Win, name: String| -> (Rect, String) {
            let (cw, ch) = (w.renderer.ui_w, w.renderer.ui_h);
            let width = (cw * (name.chars().count() + 6)).clamp(cw * 12, cw * 36);
            let h = ch * 2;
            let r = Rect {
                x: (x as usize).saturating_sub(width / 2),
                y: (y as usize).saturating_sub(h / 2),
                w: width,
                h,
            };
            (r, name)
        };
        match d.grab.clone() {
            Grab::Tab(t) => {
                w.ghost = Some(chip(w, w.tab_title(t)));
                let over = w.hits.iter().rev().find_map(|(r, ui)| match ui {
                    Ui::Tab(TabHit::Show(o)) if r.contains(x, y) => Some((*o, *r)),
                    _ => None,
                });
                let space = w.book.tab(t).map_or(0, |t| t.space);
                let here = w.window.id();
                // Over a terminal row of the same space in the sidebar: it
                // takes that row's place (upper half: before it).
                let side_tab = w.side_drags.iter().find_map(|(r, d, _)| match d {
                    sidebar::Drag::Tab((wid, o)) if *wid == here && r.contains(x, y) => {
                        Some((*o, *r))
                    }
                    _ => None,
                });
                if let Some((o, r)) = side_tab
                    && o != t
                    && w.book.tab(o).is_some_and(|o| o.space == space)
                {
                    let order = w.book.tabs_of(space);
                    let before = if y < (r.y + r.h / 2) as f64 {
                        Some(o)
                    } else {
                        order
                            .iter()
                            .position(|a| *a == o)
                            .and_then(|i| order.get(i + 1).copied())
                    };
                    if before != Some(t) {
                        w.book.move_tab(t, before);
                    }
                }
                w.drop = if side_tab.is_some() {
                    None
                } else if let Some((o, r)) = over {
                    // Over the row: it takes that tab's place (left half:
                    // before it, right half: after it).
                    if o != t {
                        let order = w.book.tabs_of(space);
                        let before = if x < (r.x + r.w / 2) as f64 {
                            Some(o)
                        } else {
                            order
                                .iter()
                                .position(|a| *a == o)
                                .and_then(|i| order.get(i + 1).copied())
                        };
                        if before != Some(t) {
                            w.book.move_tab(t, before);
                        }
                    }
                    None
                } else if !inside && let Some(other) = lit {
                    Some(DropHint {
                        target: Target::Window(other),
                        zone: Rect::default(),
                        line: false,
                    })
                } else if !inside {
                    (w.book.tabs.len() > 1).then_some(DropHint {
                        target: Target::NewWindow,
                        zone: Rect::default(),
                        line: false,
                    })
                } else if let Some((r, wid, sid)) = space_hit {
                    (wid != here || sid != space).then_some(DropHint {
                        target: Target::Space(wid, sid),
                        zone: r,
                        line: false,
                    })
                } else if t != w.book.current
                    && let Some((target, dir)) = drop_target(w, None, x, y, true)
                {
                    let r = w
                        .frames()
                        .into_iter()
                        .find(|(p, _)| *p == target)
                        .map(|(_, r)| r);
                    r.map(|r| DropHint {
                        target: Target::Pane(target, dir),
                        zone: drop_rect(r, dir),
                        line: false,
                    })
                } else {
                    None
                };
            }
            Grab::File(path) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                w.ghost = Some(chip(w, name));
                // Onto an agent card or a terminal row in the sidebar, or
                // onto a terminal: its path is typed there.
                let here = w.window.id();
                let side = w.side_drags.iter().find_map(|(r, d, _)| {
                    if !r.contains(x, y) {
                        return None;
                    }
                    let pane = match d {
                        sidebar::Drag::Agent(key) => w.panes.iter().find_map(|(id, p)| {
                            (p.pty.core_id() == Some(key.as_str()) || format!("p{id}") == *key)
                                .then_some(*id)
                        }),
                        sidebar::Drag::Tab((wid, t)) if *wid == here => w.tab_focus(*t),
                        _ => None,
                    }?;
                    Some((pane, *r))
                });
                let target = side.or_else(|| {
                    let (id, _) = w.pane_at(x, y)?;
                    let r = w.frames().into_iter().find(|(p, _)| *p == id)?.1;
                    Some((id, r))
                });
                w.drop = target.map(|(id, zone)| DropHint {
                    target: Target::Insert(id),
                    zone,
                    line: false,
                });
            }
            // A floating pane moves with the mouse; with ⌥ (or over the
            // tab row, a space, outside the window) it lands like a tile:
            // ⌥ over a tile's side puts it back in the grid there.
            Grab::Pane(id)
                if w.layout.is_floating(id)
                    && !w.zoomed
                    && inside
                    && !alt
                    && space_hit.is_none()
                    && !w.tab_bar_rect().is_some_and(|r| r.contains(x, y)) =>
            {
                w.ghost = None;
                w.drop = None;
                w.layout.move_float(id, dx, dy, area);
            }
            Grab::Pane(id) => {
                let title = w.panes.get(&id).map(Pane::title).unwrap_or_default();
                w.ghost = Some(chip(w, title));
                let several = w.layout.len() > 1;
                let space = w.book.current_space();
                let here = w.window.id();
                let bar = w.tab_bar_rect();
                w.drop = if !inside && let Some(other) = lit {
                    Some(DropHint {
                        target: Target::Window(other),
                        zone: Rect::default(),
                        line: false,
                    })
                } else if !inside {
                    (several || w.book.tabs.len() > 1).then_some(DropHint {
                        target: Target::NewWindow,
                        zone: Rect::default(),
                        line: false,
                    })
                } else if let Some(bar) = bar.filter(|r| r.contains(x, y)) {
                    several.then_some(DropHint {
                        target: Target::NewTab,
                        zone: bar,
                        line: false,
                    })
                } else if let Some((r, wid, sid)) = space_hit {
                    (several || wid != here || sid != space).then_some(DropHint {
                        target: Target::Space(wid, sid),
                        zone: r,
                        line: false,
                    })
                } else if let Some(zone) = float_zone(w, id, x, y, alt) {
                    Some(DropHint {
                        target: Target::Float(zone),
                        zone,
                        line: false,
                    })
                } else {
                    // A floating pane only goes beside a tile (a swap would
                    // float the tile instead).
                    let edges = w.layout.is_floating(id);
                    drop_target(w, Some(id), x, y, edges).and_then(|(target, dir)| {
                        let r = w.frames().into_iter().find(|(p, _)| *p == target)?.1;
                        Some(DropHint {
                            target: Target::Pane(target, dir),
                            zone: drop_rect(r, dir),
                            line: false,
                        })
                    })
                };
            }
            Grab::Corner(id) => {
                if w.layout.resize_float(id, dx, dy, area) {
                    self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
                }
            }
            Grab::Block(b) => {
                // The block lifted, in its floating size, held where it
                // was grabbed.
                let o = d.origin;
                let (gw, gh) = match w.place(b) {
                    dock::Place::Float(_) => (o.w, o.h),
                    dock::Place::Edge(_) if b == dock::Block::Usage => {
                        (o.w.min(win.w * 3 / 5), o.h)
                    }
                    dock::Place::Edge(_) => (
                        o.w.min(win.w * 2 / 5).max(o.w.min(win.w / 4)),
                        o.h.min(win.h * 7 / 10),
                    ),
                };
                let fx = (d.start.0 - o.x as f64) / o.w.max(1) as f64;
                let fy = (d.start.1 - o.y as f64) / o.h.max(1) as f64;
                let gx = (x - fx * gw as f64).clamp(0.0, win.w.saturating_sub(gw) as f64);
                let gy = (y - fy * gh as f64).clamp(0.0, win.h.saturating_sub(gh) as f64);
                let ghost = Rect {
                    x: gx as usize,
                    y: gy as usize,
                    w: gw,
                    h: gh,
                };
                let place = dock::drop_place(b, win, (x, y), ghost, 64.0 * scale);
                let mut wants = w.dock_wants();
                for want in &mut wants {
                    if want.block == b {
                        want.place = place;
                    }
                }
                let tab_h = w.tab_bar_rect().map_or(0, |r| r.h);
                let zone = dock::arrange(win, &wants, tab_h).rect(b).unwrap_or(ghost);
                w.ghost = Some((ghost, b.title().to_string()));
                w.drop = Some(DropHint {
                    target: Target::Block(b, place),
                    zone,
                    line: false,
                });
            }
            Grab::BlockCorner(b) => {
                if let dock::Place::Float(mut f) = w.place(b) {
                    f.w = (f.w + (dx / win.w.max(1) as f64) as f32).clamp(0.05, 1.0 - f.x);
                    f.h = (f.h + (dy / win.h.max(1) as f64) as f32).clamp(0.05, 1.0 - f.y);
                    self.ui.set_place(b, dock::Place::Float(f));
                    self.apply_places();
                }
            }
            Grab::Usage(id) => {
                let name = usage::AGENTS
                    .iter()
                    .find(|(i, _)| *i == id)
                    .map_or(id, |(_, n)| *n);
                let o = d.origin;
                w.ghost = Some((
                    Rect {
                        x: (x as usize).saturating_sub(o.w / 2),
                        ..o
                    },
                    name.to_string(),
                ));
            }
            Grab::Row(drag) => {
                let o = d.origin;
                let name = w
                    .side_drags
                    .iter()
                    .find(|(_, d, _)| *d == drag)
                    .map(|(_, _, n)| n.clone())
                    .unwrap_or_default();
                w.ghost = Some((
                    Rect {
                        y: (y as usize).saturating_sub(o.h / 2),
                        ..o
                    },
                    name,
                ));
                w.drop = row_target(w, &drag, y);
            }
        }
        if let Some(w) = win_ref!(self) {
            w.window.request_redraw();
        }
        self.ui_drag = Some(d);
    }

    /// While a tab or pane is dragged outside its window: the other
    /// Ringmaster window under the mouse, lit as where it would land (its
    /// pane area washed in the accent). None elsewhere.
    fn light_drop_window(&mut self, grab: &Grab) -> Option<WindowId> {
        let other = matches!(grab, Grab::Tab(_) | Grab::Pane(_))
            .then(|| self.window_at_mouse())
            .flatten();
        if self.drop_window != other {
            self.unlight_drop_window();
            if let Some(o) = other.and_then(|o| self.wins.get_mut(&o)) {
                o.drop = Some(DropHint {
                    target: Target::NewTab,
                    zone: o.area(),
                    line: false,
                });
                o.window.request_redraw();
            }
            self.drop_window = other;
        }
        other
    }

    fn unlight_drop_window(&mut self) {
        if let Some(o) = self.drop_window.take().and_then(|o| self.wins.get_mut(&o)) {
            o.drop = None;
            o.zone_shown = None;
            o.window.request_redraw();
        }
    }

    /// Another shown regular window (not the quick terminal, not empty)
    /// frontmost under the mouse.
    fn window_at_mouse(&self) -> Option<WindowId> {
        let here = self.active?;
        let w = win_ref!(self)?;
        let (x, y) = (self.mouse.x, self.mouse.y);
        if Self::win_rect(w).contains(x, y) {
            return None;
        }
        let at = self.screen_mouse()?;
        let n = os::window_number_at(at.x, at.y);
        if n == 0 {
            return None;
        }
        self.wins.iter().find_map(|(id, o)| {
            (*id != here
                && Some(*id) != self.quick
                && o.closed_until.is_none()
                && !o.retired
                && !o.empty
                && os::window_number(&o.window) == n)
                .then_some(*id)
        })
    }

    /// A space row of the active window's sidebar under the mouse:
    /// where, and which space of which window.
    fn side_space_at(&self, x: f64, y: f64) -> Option<(Rect, WindowId, workspace::SpaceId)> {
        let w = win_ref!(self)?;
        w.side_drags.iter().find_map(|(r, d, _)| match d {
            sidebar::Drag::Space((wid, tab)) if r.contains(x, y) => {
                let sid = self.wins.get(wid)?.book.tab(*tab)?.space;
                Some((*r, *wid, sid))
            }
            _ => None,
        })
    }

    /// Types `path` (escaped, like Terminal.app) into pane `id` of the
    /// active window, which is shown and focused.
    fn insert_path(&mut self, id: PaneId, path: &std::path::Path) {
        let Some(w) = win!(self) else { return };
        let Some(p) = w.panes.get_mut(&id) else {
            return;
        };
        if p.read_only {
            return;
        }
        if p.term.chat.is_some() {
            self.chat_attach(id, path);
        } else {
            paste(p, &panels::drop_text(path));
        }
        let Some(w) = win!(self) else { return };
        if w.peek != Some(id) {
            w.reveal(id);
        }
        w.window.request_redraw();
    }

    /// Esc while dragging: nothing moves.
    fn cancel_drag(&mut self) -> bool {
        let Some(d) = self.ui_drag.take() else {
            return false;
        };
        self.unlight_drop_window();
        if let Some(w) = win!(self) {
            w.drop = None;
            w.ghost = None;
            w.window.set_cursor(CursorIcon::Default);
            w.window.request_redraw();
        }
        if matches!(d.grab, Grab::BlockCorner(_)) {
            self.save_ui();
        }
        true
    }

    /// The mouse let go: what was held lands where the hint showed (or a
    /// held-back click runs).
    fn drop_ui(&mut self, event_loop: &ActiveEventLoop) {
        let Some(d) = self.ui_drag.take() else { return };
        self.unlight_drop_window();
        let Some(w) = win!(self) else { return };
        let hint = w.drop.take();
        w.ghost = None;
        w.window.request_redraw();
        if !d.moving {
            if let Some(ui) = d.click {
                self.ui_click(event_loop, ui, false);
            }
            return;
        }
        w.window.set_cursor(CursorIcon::Default);
        self.hover_ui = None;
        let target = hint.map(|h| h.target);
        match (d.grab, target) {
            (Grab::Pane(id), Some(Target::Pane(target, dir))) => {
                let moved = match dir {
                    Some(dir) => w.layout.move_pane(id, target, dir),
                    None => w.layout.swap(id, target),
                };
                if moved {
                    w.zoomed = false;
                    w.set_focus(id);
                    w.relayout();
                }
            }
            (Grab::File(path), Some(Target::Insert(id))) => {
                self.insert_path(id, &path);
            }
            (Grab::Pane(id), Some(Target::Float(r))) => {
                let area = w.area();
                let f = |v: usize, from: usize, len: usize| {
                    (v.saturating_sub(from) as f32 / len.max(1) as f32).clamp(0.0, 1.0)
                };
                let floated = w.layout.float_at(
                    id,
                    f(r.x, area.x, area.w),
                    f(r.y, area.y, area.h),
                    r.w as f32 / area.w.max(1) as f32,
                    r.h as f32 / area.h.max(1) as f32,
                );
                if floated {
                    w.zoomed = false;
                    w.set_focus(id);
                    w.relayout();
                }
            }
            (Grab::Pane(id), Some(Target::NewTab)) => self.pane_to_tab(id, None),
            (Grab::Pane(id), Some(Target::Space(wid, sid))) => {
                self.pane_to_tab(id, Some((wid, sid)))
            }
            (Grab::Pane(id), Some(Target::NewWindow)) => self.pane_to_window(event_loop, id),
            (Grab::Pane(id), Some(Target::Window(wid))) => {
                if let Some(sid) = self.wins.get(&wid).map(|o| o.book.current_space()) {
                    self.pane_to_tab(id, Some((wid, sid)));
                    self.focus_window(wid);
                }
            }
            (Grab::Tab(t), Some(Target::Window(wid))) => {
                if let Some(sid) = self.wins.get(&wid).map(|o| o.book.current_space()) {
                    self.tab_to_space(t, wid, sid);
                    self.focus_window(wid);
                }
            }
            (Grab::Tab(t), Some(Target::Pane(target, Some(dir)))) => {
                self.tab_into_pane(t, target, dir)
            }
            (Grab::Tab(t), Some(Target::Space(wid, sid))) => self.tab_to_space(t, wid, sid),
            (Grab::Tab(t), Some(Target::NewWindow)) => {
                let at = self.screen_mouse();
                if let Some(w) = win!(self) {
                    w.show_tab(t);
                }
                if self.move_tab_to_new_window(event_loop) {
                    self.place_new_window(at);
                }
            }
            (Grab::Block(b), Some(Target::Block(_, place))) => {
                self.ui.set_place(b, place);
                self.apply_places();
                self.save_ui();
            }
            (Grab::BlockCorner(_), _) => self.save_ui(),
            (Grab::Row(drag), Some(Target::Row(before))) => self.move_row(&drag, before),
            (Grab::Usage(id), _) => self.drop_usage_item(id),
            (Grab::Corner(_), _) => self.resize_deadline = Some(Instant::now()),
            _ => {}
        }
        self.redraw_all();
    }

    /// Every window takes the block places in `self.ui`.
    fn apply_places(&mut self) {
        let places = dock::Block::ALL.map(|b| self.ui.place(b));
        for w in self.wins.values_mut() {
            if w.places != places {
                w.places = places;
                w.window.request_redraw();
            }
        }
        // Grids follow once things settle (as with window resizes).
        self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
    }

    fn save_ui(&mut self) {
        if let Err(e) = dock::save(&dock::path(), &self.ui) {
            eprintln!("ring: saving ui.toml: {e}");
        }
    }

    /// The mouse in screen points (for placing a new window there).
    fn screen_mouse(&self) -> Option<LogicalPosition<f64>> {
        let w = win_ref!(self)?;
        let scale = w.window.scale_factor();
        let at = w.window.inner_position().ok()?.to_logical::<f64>(scale);
        Some(LogicalPosition::new(
            at.x + self.mouse.x / scale,
            at.y + self.mouse.y / scale,
        ))
    }

    /// Puts the active (just opened) window's top left near `at`.
    fn place_new_window(&mut self, at: Option<LogicalPosition<f64>>) {
        let (Some(at), Some(w)) = (at, win_ref!(self)) else {
            return;
        };
        let scale = w.window.scale_factor();
        let size = w.window.outer_size().to_logical::<f64>(scale);
        let (mut x, mut y) = (at.x - 80.0, at.y - 20.0);
        // Kept on the screen under the mouse.
        let screen = w
            .window
            .available_monitors()
            .find(|m| {
                let p = m.position().to_logical::<f64>(m.scale_factor());
                let s = m.size().to_logical::<f64>(m.scale_factor());
                at.x >= p.x && at.y >= p.y && at.x < p.x + s.width && at.y < p.y + s.height
            })
            .or_else(|| w.window.current_monitor());
        if let Some(m) = screen {
            let p = m.position().to_logical::<f64>(m.scale_factor());
            let s = m.size().to_logical::<f64>(m.scale_factor());
            x = x.min(p.x + s.width - size.width).max(p.x);
            y = y.min(p.y + s.height - size.height).max(p.y);
        }
        w.window.set_outer_position(LogicalPosition::new(x, y));
    }

    /// Pane `id` (of the shown tab) becomes a tab of its own: in the
    /// current space, or in space `to` (of this window or another one).
    fn pane_to_tab(&mut self, id: PaneId, to: Option<(WindowId, workspace::SpaceId)>) {
        let Some(here) = self.active else { return };
        let Some(w) = win!(self) else { return };
        let (wid, space) = to.unwrap_or((here, w.book.current_space()));
        if w.layout.len() < 2 {
            // Its only pane: the whole tab moves.
            if to.is_some() {
                let t = w.book.current;
                self.tab_to_space(t, wid, space);
            }
            return;
        }
        if !w.layout.remove(id) {
            return;
        }
        if w.focused == id {
            w.focused = w.layout.panes()[0];
        }
        w.zoomed = false;
        if wid == here {
            let tid = w.book.insert(space, TabState::new(id));
            w.show_tab(tid);
            w.drop_ghosts(space);
        } else {
            w.relayout();
            let Some(pane) = w.panes.remove(&id) else {
                return;
            };
            self.adopt_tab(wid, space, TabState::new(id), vec![(id, pane)]);
        }
        if to.is_some() {
            self.follow_folder(&[id], wid, space);
        }
        self.redraw_all();
    }

    /// A tab (its state and panes, taken from another window) becomes a
    /// tab of space `sid` in window `wid`, shown there.
    fn adopt_tab(
        &mut self,
        wid: WindowId,
        sid: workspace::SpaceId,
        state: TabState,
        panes: Vec<(PaneId, Pane)>,
    ) {
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        w.panes.extend(panes);
        let sid = if w.book.space(sid).is_some() {
            sid
        } else {
            w.book.current_space()
        };
        let tid = w.book.insert(sid, state);
        w.show_tab(tid);
        w.drop_ghosts(sid);
        w.relayout();
        if !no_activate() {
            w.window.focus_window();
        }
        self.active = Some(wid);
        self.redraw_all();
    }

    /// Pane `id` (of the shown tab) goes to a window of its own at the
    /// mouse; a tab's only pane takes its tab along.
    fn pane_to_window(&mut self, event_loop: &ActiveEventLoop, id: PaneId) {
        let at = self.screen_mouse();
        let Some(w) = win!(self) else { return };
        if w.layout.len() < 2 {
            if self.move_tab_to_new_window(event_loop) {
                self.place_new_window(at);
            }
            return;
        }
        if !w.layout.remove(id) {
            return;
        }
        if w.focused == id {
            w.focused = w.layout.panes()[0];
        }
        w.zoomed = false;
        w.relayout();
        let Some(pane) = w.panes.remove(&id) else {
            return;
        };
        let from = self.active;
        self.adopt_next = Some((TabState::new(id), vec![(id, pane)]));
        let cwd = self.user.config.start_dir();
        match self.open_window(event_loop, cwd, None) {
            Ok(_) => self.place_new_window(at),
            Err(e) => {
                eprintln!("ring: move a pane to a new window: {e}");
                if let Some((state, panes)) = self.adopt_next.take()
                    && let Some(w) = from.and_then(|f| self.wins.get_mut(&f))
                {
                    w.panes.extend(panes);
                    let space = w.book.current_space();
                    let tid = w.book.insert(space, state);
                    w.show_tab(tid);
                }
            }
        }
        self.redraw_all();
    }

    /// Takes tab `t` out of the window's book; a space's last tab leaves
    /// a placeholder so the space stays (spaces are projects).
    fn detach_tab(&mut self, t: workspace::TabId) -> Option<TabState> {
        let ghost = self.next_id;
        let w = win!(self)?;
        let space = w.book.tab(t)?.space;
        if w.book.tabs_of(space).len() == 1 {
            if let Some(dir) = w.space_cwd(space)
                && let Some(s) = w.book.space_mut(space)
            {
                s.dir = Some(dir);
            }
            let state = if t == w.book.current {
                let state = w.take_tab();
                w.put_tab(TabState::new(ghost));
                state
            } else {
                let (_, slot) = w.book.parked_mut().find(|(id, _)| *id == t)?;
                std::mem::replace(slot, TabState::new(ghost))
            };
            self.next_id += 1;
            return Some(state);
        }
        if t == w.book.current {
            let state = w.take_tab();
            match w.book.remove_current() {
                Some((_, next)) => w.put_tab(next),
                None => {
                    w.put_tab(state);
                    return None;
                }
            }
            Some(state)
        } else {
            w.book.remove_parked(t)
        }
    }

    /// Tab `t`'s panes join the shown tab on the `dir` side of `target`.
    fn tab_into_pane(
        &mut self,
        t: workspace::TabId,
        target: PaneId,
        dir: engine::layout::Direction,
    ) {
        let Some(w) = win_ref!(self) else { return };
        if t == w.book.current {
            return;
        }
        let Some(state) = self.detach_tab(t) else {
            return;
        };
        let Some(w) = win!(self) else { return };
        let focus = state.focused;
        w.zoomed = false;
        if w.layout.graft(target, dir, state.layout) {
            w.set_focus(focus);
        }
        w.after_tab_change();
        self.redraw_all();
    }

    /// Tab `t` moves to space `sid` of window `wid` (this one or another)
    /// and is shown there.
    fn tab_to_space(&mut self, t: workspace::TabId, wid: WindowId, sid: workspace::SpaceId) {
        let Some(here) = self.active else { return };
        let Some(w) = win_ref!(self) else { return };
        if wid == here
            && (w.book.tab(t).is_none_or(|x| x.space == sid) || w.book.space(sid).is_none())
        {
            return;
        }
        let Some(state) = self.detach_tab(t) else {
            return;
        };
        let moved = state.layout.panes();
        let Some(w) = win!(self) else { return };
        if wid == here {
            let tid = w.book.insert(sid, state);
            w.show_tab(tid);
            w.drop_ghosts(sid);
            w.after_tab_change();
        } else {
            w.after_tab_change();
            let panes: Vec<(PaneId, Pane)> = state
                .layout
                .panes()
                .into_iter()
                .filter_map(|p| Some((p, w.panes.remove(&p)?)))
                .collect();
            self.adopt_tab(wid, sid, state, panes);
        }
        self.follow_folder(&moved, wid, sid);
        self.redraw_all();
    }

    /// Shells that moved into space `sid` of window `wid` go to its folder
    /// (`move_follows_folder`): only local ones waiting at an empty prompt
    /// whose folder isn't already inside it; a program or typed text is
    /// never disturbed.
    fn follow_folder(&mut self, panes: &[PaneId], wid: WindowId, sid: workspace::SpaceId) {
        if !self.user.config.move_follows_folder {
            return;
        }
        let Some(w) = self.wins.get_mut(&wid) else {
            return;
        };
        let Some(dir) = w
            .book
            .space(sid)
            .filter(|s| s.machine.is_none())
            .and_then(|s| s.dir.clone())
        else {
            return;
        };
        // Typed raw, a control character would end the line early.
        if dir.to_string_lossy().chars().any(char::is_control) {
            return;
        }
        for id in panes {
            let Some(p) = w.panes.get_mut(id) else {
                continue;
            };
            // A prompt of something run from the shell (ssh, a nested
            // shell) has the shell's marks too: only the shell itself.
            if !p.term.input_empty() || p.pty.running_program().is_some() {
                continue;
            }
            let cwd = Self::pane_cwd(p);
            if cwd.is_some_and(|c| c.starts_with(&dir)) {
                continue;
            }
            let cmd = format!("cd {}\r", shell_quote(&dir.to_string_lossy()));
            p.pty.write(cmd.as_bytes());
        }
    }

    /// A dragged sidebar row lands before `before` (None: its list's end).
    fn move_row(&mut self, drag: &sidebar::Drag<Spot>, before: Option<sidebar::Drag<Spot>>) {
        match drag {
            // Terminal rows are dragged as tabs (Grab::Tab), never as rows.
            sidebar::Drag::Tab(_) => {}
            sidebar::Drag::Space((wid, tab)) => {
                let Some(w) = self.wins.get_mut(wid) else {
                    return;
                };
                let Some(sid) = w.book.tab(*tab).map(|t| t.space) else {
                    return;
                };
                let before = match before {
                    Some(sidebar::Drag::Space((bw, bt))) if bw == *wid => {
                        w.book.tab(bt).map(|t| t.space)
                    }
                    _ => None,
                };
                w.book.drag_space(sid, before);
            }
            sidebar::Drag::Machine(target) => {
                let mut list = self.user.config.machines.clone();
                list.retain(|m| m != target);
                let at = match &before {
                    Some(sidebar::Drag::Machine(b)) => {
                        list.iter().position(|m| m == b).unwrap_or(list.len())
                    }
                    _ => list.len(),
                };
                list.insert(at, target.clone());
                if list != self.user.config.machines {
                    if let Err(e) = settings::save("machines", &machines::toml_list(&list)) {
                        self.error_toast("Couldn't save machines", &e);
                        return;
                    }
                    self.reload_config();
                }
            }
            sidebar::Drag::Agent(key) => {
                // The agents as listed, without the dragged one; it goes in
                // at its new place. Above the last pinned one (or among
                // them) it is pinned there; below, it isn't.
                let Some(w) = win_ref!(self) else { return };
                let listed: Vec<String> = w
                    .side_drags
                    .iter()
                    .filter_map(|(_, d, _)| match d {
                        sidebar::Drag::Agent(k) if k != key => Some(k.clone()),
                        _ => None,
                    })
                    .collect();
                let pinned: Vec<String> = listed
                    .iter()
                    .filter(|k| self.ui.pinned.contains(k))
                    .cloned()
                    .collect();
                let at = match &before {
                    Some(sidebar::Drag::Agent(b)) => {
                        listed.iter().position(|k| k == b).unwrap_or(listed.len())
                    }
                    _ => listed.len(),
                };
                let mut order = pinned;
                if at <= order.len() {
                    order.insert(at, key.clone());
                }
                // Pins of agents not listed now stay (their terminal may
                // come back).
                let gone: Vec<String> = self
                    .ui
                    .pinned
                    .iter()
                    .filter(|k| *k != key && !listed.contains(k))
                    .cloned()
                    .collect();
                order.extend(gone);
                if order != self.ui.pinned {
                    self.ui.pinned = order;
                    self.save_ui();
                }
            }
        }
        self.redraw_all();
    }

    /// Pins agent `key` at the top of the sidebar, or unpins it.
    fn pin_agent(&mut self, key: &str, on: bool) {
        self.ui.pinned.retain(|k| k != key);
        if on {
            self.ui.pinned.push(key.to_string());
        }
        self.save_ui();
        self.redraw_all();
    }

    /// Sets the sidebar width from the mouse while dragging its edge. The
    /// width is for this session (every window), like a View menu choice.
    fn drag_sidebar(&mut self) {
        let Some(w) = win_ref!(self) else { return };
        let cell = w.renderer.ui_w.max(1) as f64;
        let pad = w.renderer.padding_px().max(w.renderer.ui_w / 2) as f64;
        let width = w.window.inner_size().width as f64;
        let max = (width / cell / 2.0).max(10.0);
        let from_edge = match w.place(dock::Block::Sidebar) {
            dock::Place::Edge(dock::Edge::Right) => width - self.mouse.x,
            _ => self.mouse.x,
        };
        let raw = (from_edge - pad) / cell;
        match sidebar_drag_step(w.sidebar_cols, raw) {
            SideDrag::Stay => return,
            SideDrag::Fold => return self.fold_sidebar_by_drag(),
            SideDrag::Width => {}
        }
        let cols = raw.round().clamp(SIDEBAR_MIN, max) as usize;
        if cols == w.sidebar_cols {
            return;
        }
        self.user.config.sidebar_width = cols as u16;
        let quick = self.quick;
        let opening = w.sidebar_cols == 0;
        for (id, w) in self.wins.iter_mut() {
            // Pulled out of a folded sidebar: every window shows it again.
            if Some(*id) != quick && (w.sidebar_cols > 0 || opening) && !w.bare {
                w.sidebar_cols = cols;
                w.side_slide = None;
                w.window.request_redraw();
            }
        }
        if opening {
            self.refresh_core_infos();
        }
        // Grids follow once the drag settles (as with window resizes).
        self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
    }

    /// The sidebar shown or folded (Cmd+\\, its edge): kept in config.toml
    /// like Settings > Layout > Sidebar, so both say the same, a reload
    /// doesn't bring a folded one back and a relaunch keeps it.
    fn remember_sidebar(&mut self, shown: bool) {
        if self.user.config.sidebar != shown {
            self.user.config.sidebar = shown;
            if let Err(e) = settings::save("sidebar", if shown { "true" } else { "false" }) {
                eprintln!("ring: settings: {e}");
            }
        }
    }

    /// A width dragged by hand, kept like the Sidebar width setting.
    fn remember_sidebar_width(&mut self, cols: usize) {
        let cols = cols as u16;
        if self.user.config.sidebar_width != cols {
            self.user.config.sidebar_width = cols;
            if let Err(e) = settings::save("sidebar_width", &cols.to_string()) {
                eprintln!("ring: settings: {e}");
            }
        }
    }

    /// The sidebar's edge dragged well past its narrowest: it folds away
    /// (as with Cmd+\\), keeping the width it had before the drag.
    fn fold_sidebar_by_drag(&mut self) {
        self.sidebar_drag = false;
        let cols = self.side_drag_from.max(SIDEBAR_MIN as usize);
        self.remember_sidebar_width(cols);
        self.remember_sidebar(false);
        let quick = self.quick;
        for (id, w) in self.wins.iter_mut() {
            if Some(*id) != quick && w.sidebar_cols > 0 {
                w.sidebar_cols = cols;
                w.slide_sidebar(false, cols);
            }
        }
        self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
    }

    fn on_mouse_move(&mut self, position: PhysicalPosition<f64>) {
        self.mouse = position;
        if let Some(w) = win_ref!(self) {
            w.window.set_cursor_visible(true);
        }
        self.tip_moved();
        if self.sidebar_drag {
            self.drag_sidebar();
            return;
        }
        if self.ui_drag.is_some() {
            self.drag_ui();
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
        let busy = self.drag.is_some() || self.mouse_held.is_some() || self.chat_drag.is_some();
        let want = if busy {
            None
        } else if self.over_sidebar_edge() {
            Some(CursorIcon::ColResize)
        } else if self.float_corner_under_mouse().is_some()
            || matches!(self.ui_hit(), Some((_, Ui::GripCorner(_))))
        {
            Some(CursorIcon::NwseResize)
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
        // Over Ringmaster's own interface: highlight what's under the mouse
        // (redraw when that changes) and show a hand over clickable parts.
        let hit = if self.drag.is_none() && self.chat_drag.is_none() {
            self.ui_hit()
        } else {
            None
        };
        let under = hit.as_ref().map(|(r, _)| *r);
        if under != self.hover_ui {
            self.hover_ui = under;
            if let Some(w) = win_ref!(self) {
                w.window.request_redraw();
                w.window.set_cursor(match &hit {
                    Some((_, Ui::None)) => CursorIcon::Default,
                    Some(_) => CursorIcon::Pointer,
                    None => CursorIcon::Text,
                });
            }
        }
        if hit.is_some() {
            self.chat_cursor = None;
            return;
        }
        if self.chat_mouse_move() {
            return;
        }
        self.update_hover_link();
        let button = self.mouse_held.unwrap_or(mouse_button::NONE);
        if self.drag.is_none() && self.report_mouse(button, MouseAction::Motion) {
            return;
        }
        if self.drag.is_none() {
            return;
        }
        // Past the top or bottom: the view scrolls on its own
        // (about_to_wait) while the mouse stays there.
        if self.update_drag_selection() != 0 {
            self.sel_scroll_at.get_or_insert_with(Instant::now);
        } else {
            self.sel_scroll_at = None;
        }
    }

    fn on_wheel(&mut self, delta: MouseScrollDelta) {
        if self.shortcuts_wheel(delta)
            || self.palette_wheel(delta)
            || self.settings_wheel(delta)
            || self.sidebar_wheel(delta)
        {
            return;
        }
        let Some(w) = win!(self) else { return };
        if let Some(kind) = w.panel_at(self.mouse.x, self.mouse.y) {
            let rows = match delta {
                MouseScrollDelta::LineDelta(_, y) => -(y * 3.0) as isize,
                MouseScrollDelta::PixelDelta(p) => -(p.y / w.renderer.cell_h as f64) as isize,
            };
            if let Some(v) = w.panel_slot(kind).as_mut() {
                let max = v.rows.len().saturating_sub(1) as isize;
                v.scroll = (v.scroll as isize + rows).clamp(0, max) as usize;
            }
            w.window.request_redraw();
            return;
        }
        let Some((id, _)) = w.pane_at(self.mouse.x, self.mouse.y) else {
            return;
        };
        if w.panes.get(&id).is_some_and(|p| p.term.chat.is_some()) {
            self.chat_wheel(id, delta);
            return;
        }
        let cell_h = w.renderer.cell_h as f64;
        let speed = self.user.config.mouse_scroll_multiplier.clamp(0.01, 100.0);
        if self.pixel_wheel(id, delta, cell_h * speed, speed) {
            return;
        }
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
            eprintln!("ring: {name}: {e}");
            Default::default()
        })
    };
    r.set_cell_adjust(
        adjust("adjust_cell_width", &cfg.adjust_cell_width),
        adjust("adjust_cell_height", &cfg.adjust_cell_height),
    );
    r.app_zoom = cfg.app_look().then(|| cfg.view_zoom());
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
    if p.term.chat.is_some() {
        p.chat_view.borrow_mut().dock.type_text(text);
        return;
    }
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

/// Secure Keyboard Entry is a macOS feature: never on elsewhere.
#[cfg(not(target_os = "macos"))]
mod secure_input {
    pub fn set(_on: bool) -> bool {
        false
    }
}

/// macOS Secure Keyboard Entry: other apps can't read keystrokes while on.
#[cfg(target_os = "macos")]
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
    let mut cmd = if as_text {
        open_text_command()
    } else {
        os::open_command()
    };
    if let Err(e) = cmd.arg(path).spawn() {
        eprintln!("ring: open {}: {e}", path.display());
    }
}

/// Opens a file in the default text editor (`open -t`; Linux: xdg-open).
fn open_text_command() -> Command {
    let mut cmd = os::open_command();
    if cfg!(target_os = "macos") {
        cmd.arg("-t");
    }
    cmd
}

/// Writes `text` to a cache file and opens it in the default text editor.
/// The action parameter naming a panel.
fn panels_kind_name(kind: panels::Kind) -> String {
    match kind {
        panels::Kind::Changes => "changes".into(),
        panels::Kind::Files => "files".into(),
    }
}

/// The window's transparency, background color and blur from the config
/// (`opaque`: background_opacity is toggled off for now).
/// With `glass` the blur is the window's backdrop view (see
/// `glass::Panels::set_backdrop`), so CoreGraphics' blur stays off: the two
/// together turn the background black.
fn set_window_look(
    window: &Window,
    cfg: &config::Config,
    theme: &config::Theme,
    opaque: bool,
    glass: bool,
) {
    let opacity = if opaque { 1.0 } else { cfg.background_opacity };
    window.set_transparent(opacity < 1.0);
    // The window's appearance follows the theme, not the system: glass,
    // title bar buttons and sheets are dark under a dark theme and light
    // under a light one (else a light theme gets dark glass in Dark Mode).
    window.set_theme(Some(if is_dark(theme.background) {
        winit::window::Theme::Dark
    } else {
        winit::window::Theme::Light
    }));
    os::set_titlebar_background(window, theme.background, opacity);
    os::set_blur(
        window,
        if opacity < 1.0 && !glass {
            cfg.background_blur
        } else {
            0
        },
    );
}

/// Where pane `id`, dragged to (x, y), would land: the tile under the
/// mouse and its nearest edge (None: its middle, swap places).
/// An SF Symbol for a file in the Files list, by its extension.
fn file_symbol(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some(
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "tif" | "tiff" | "bmp"
            | "ico" | "icns" | "svg",
        ) => "photo",
        Some("pdf") => "doc.richtext",
        Some("md" | "txt" | "rst" | "org") => "doc.text",
        Some("zip" | "gz" | "tgz" | "xz" | "zst" | "tar" | "7z" | "rar") => "doc.zipper",
        Some("mp3" | "wav" | "flac" | "m4a" | "ogg" | "aiff") => "waveform",
        Some("mp4" | "mov" | "mkv" | "webm" | "avi") => "film",
        Some("toml" | "json" | "yaml" | "yml" | "ini" | "conf" | "lock" | "plist" | "xml") => {
            "gearshape"
        }
        Some(_) if is_code_ext(name) => "chevron.left.forwardslash.chevron.right",
        _ => "doc",
    }
}

fn is_code_ext(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some(
            "rs" | "py"
                | "c"
                | "h"
                | "cc"
                | "cpp"
                | "hpp"
                | "go"
                | "js"
                | "ts"
                | "tsx"
                | "jsx"
                | "swift"
                | "java"
                | "kt"
                | "rb"
                | "lua"
                | "sh"
                | "zsh"
                | "fish"
                | "html"
                | "css"
                | "scss"
                | "sql"
                | "zig"
                | "hs"
                | "ml"
                | "cs"
                | "php"
                | "vue"
                | "svelte"
                | "dart"
                | "ex"
                | "exs"
                | "nim"
                | "r"
                | "jl"
        )
    )
}

/// Where a dragged tile would float: over its own place, or anywhere in
/// the panes with ⌥ held. The size `Layout::float` gives (60 % of the
/// area), its header under the mouse. None when it can't float (the last
/// tile) or the mouse is elsewhere.
fn float_zone(w: &Win, id: PaneId, x: f64, y: f64, alt: bool) -> Option<Rect> {
    if w.zoomed || w.peek.is_some() || w.layout.is_floating(id) || w.layout.tiled().len() < 2 {
        return None;
    }
    let area = w.area();
    let own = w.frames().into_iter().find(|(p, _)| *p == id)?.1;
    if !(own.contains(x, y) || alt && area.contains(x, y)) {
        return None;
    }
    Some(float_rect(area, x, y, w.header_px().max(w.renderer.ui_h)))
}

/// A floating pane's rect 60 % of `area`, centered on x, its header
/// (`head` px) under y, kept inside the area.
fn float_rect(area: Rect, x: f64, y: f64, head: usize) -> Rect {
    let (fw, fh) = (area.w * 3 / 5, area.h * 3 / 5);
    let left = (x as usize).saturating_sub(fw / 2).max(area.x);
    let top = (y as usize).saturating_sub(head / 2).max(area.y);
    Rect {
        x: left.min(area.x + area.w - fw),
        y: top.min(area.y + area.h - fh),
        w: fw,
        h: fh,
    }
}

fn drop_target(
    w: &Win,
    id: Option<PaneId>,
    x: f64,
    y: f64,
    edges_only: bool,
) -> Option<(PaneId, Option<engine::layout::Direction>)> {
    use engine::layout::Direction;
    if w.zoomed || w.peek.is_some() || w.shown_ghost() {
        return None;
    }
    let (target, r) = w
        .frames()
        .into_iter()
        .filter(|(p, _)| !w.layout.is_floating(*p))
        .find(|(_, r)| r.contains(x, y))?;
    if Some(target) == id {
        return None;
    }
    let fx = (x - r.x as f64) / r.w.max(1) as f64;
    let fy = (y - r.y as f64) / r.h.max(1) as f64;
    let edges = [
        (fx, Direction::Left),
        (1.0 - fx, Direction::Right),
        (fy, Direction::Up),
        (1.0 - fy, Direction::Down),
    ];
    let (near, dir) = edges
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("four edges");
    // The outer third of a pane is its edge (a big target); the middle
    // swaps.
    Some((target, (edges_only || near < 1.0 / 3.0).then_some(dir)))
}

/// Where a dragged sidebar row would go with the mouse at height `y`: a
/// line before the first row of its list (and group) whose middle is
/// below the mouse, else after the list's last row.
fn row_target(w: &Win, drag: &sidebar::Drag<Spot>, y: f64) -> Option<DropHint> {
    // A space's group: grouped (worktree) spaces move among siblings.
    let parent_of = |d: &sidebar::Drag<Spot>| -> Option<Option<workspace::SpaceId>> {
        match d {
            sidebar::Drag::Space((wid, tab)) if w.window.id() == *wid => {
                let sid = w.book.tab(*tab)?.space;
                Some(w.book.space(sid)?.group())
            }
            _ => None,
        }
    };
    let same_list = |d: &sidebar::Drag<Spot>| match (drag, d) {
        (sidebar::Drag::Space(_), sidebar::Drag::Space(_)) => {
            parent_of(drag).is_some() && parent_of(d) == parent_of(drag)
        }
        (sidebar::Drag::Agent(_), sidebar::Drag::Agent(_))
        | (sidebar::Drag::Machine(_), sidebar::Drag::Machine(_)) => true,
        _ => false,
    };
    let list: Vec<&(Rect, sidebar::Drag<Spot>, String)> = w
        .side_drags
        .iter()
        .filter(|(_, d, _)| same_list(d))
        .collect();
    let last = list.last()?;
    let px = w.renderer.scale().round().max(1.0) as usize;
    let line = |r: &Rect, top: usize| Rect {
        x: r.x,
        y: top.saturating_sub(px),
        w: r.w,
        h: px * 2,
    };
    let before = list.iter().find(|(r, _, _)| (r.y + r.h / 2) as f64 > y);
    Some(match before {
        Some((r, d, _)) => DropHint {
            target: Target::Row(Some(d.clone())),
            zone: line(r, r.y),
            line: true,
        },
        None => DropHint {
            target: Target::Row(None),
            zone: line(&last.0, last.0.y + last.0.h),
            line: true,
        },
    })
}

/// The part of a pane's frame a drop on `dir` takes (all of it: a swap).
fn drop_rect(r: Rect, dir: Option<engine::layout::Direction>) -> Rect {
    use engine::layout::Direction;
    match dir {
        None => r,
        Some(Direction::Left) => Rect { w: r.w / 2, ..r },
        Some(Direction::Right) => Rect {
            x: r.x + r.w / 2,
            w: r.w - r.w / 2,
            ..r
        },
        Some(Direction::Up) => Rect { h: r.h / 2, ..r },
        Some(Direction::Down) => Rect {
            y: r.y + r.h / 2,
            h: r.h - r.h / 2,
            ..r
        },
    }
}

/// Whether a color (0xRRGGBB) is dark: relative luminance under the
/// middle (sRGB weights).
fn is_dark(rgb: u32) -> bool {
    let ch = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0) < 0.5
}

/// The logo of what runs in a pane: its agent (status report), else the
/// program in front (a local pane asks the PTY; a core one uses the core's
/// last report).
fn pane_icon(p: &Pane, infos: &[daemon::proto::Info]) -> Option<&'static icons::Icon> {
    if let Some(s) = &p.status
        && let Some(i) = icons::find(&s.app)
    {
        return Some(i);
    }
    pane_program(p, infos).and_then(|name| icons::find(&name))
}

/// The program in front in a pane (not the shell): a local pane asks its
/// PTY, a core one uses the core's last report.
fn pane_program(p: &Pane, infos: &[daemon::proto::Info]) -> Option<String> {
    match &p.pty {
        backend::Backend::Local(pty) => pty.running_program(),
        backend::Backend::Core(c) => infos
            .iter()
            .find(|i| i.id == c.id)
            .and_then(|i| i.foreground.clone()),
    }
}

/// Where an agent dropped at `x` lands among the `shown` ones (index with
/// it taken out): the place of the item under the mouse, after it past its
/// middle; left of the first / right of the last item clamp. None: no
/// items drawn.
fn usage_drop_index(
    items: &[(Rect, &'static str)],
    shown: &[&'static str],
    id: &str,
    x: usize,
) -> Option<usize> {
    let others: Vec<&'static str> = shown.iter().copied().filter(|i| *i != id).collect();
    let first = items.iter().map(|(r, _)| r.x).min()?;
    if x < first {
        return Some(0);
    }
    // Items to the left of the mouse's position (by their middles).
    let before = items
        .iter()
        .filter(|(r, i)| *i != id && r.x + r.w / 2 <= x)
        .count();
    Some(before.min(others.len()))
}

/// An agent's name in the usage bar's menu and Settings.
fn usage_title(id: &str) -> &'static str {
    match id {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode (Today's Cost)",
        _ => "Antigravity (agy)",
    }
}

/// The usage bar shows when on and some agent is picked.
fn usage_bar_on(cfg: &config::Config) -> bool {
    !usage::shown(cfg).is_empty()
}

/// RING_NO_ACTIVATE=1: windows open without taking the focus.
static STARTUP: std::sync::OnceLock<(Instant, bool)> = std::sync::OnceLock::new();

fn startup_marks_on() -> bool {
    STARTUP
        .get_or_init(|| {
            (
                Instant::now(),
                std::env::var_os("RING_STARTUP_TIMES").is_some(),
            )
        })
        .1
}

/// `RING_STARTUP_TIMES=1`: prints how long launch took up to `stage`
/// (stderr): the first window, each pane's first output and prompt.
fn startup_mark(stage: &str) {
    let (t0, on) = STARTUP.get_or_init(|| {
        (
            Instant::now(),
            std::env::var_os("RING_STARTUP_TIMES").is_some(),
        )
    });
    if *on {
        eprintln!(
            "ring: startup {:>7.1} ms  {stage}",
            t0.elapsed().as_secs_f64() * 1e3
        );
    }
}

/// Frames for terminal output: gathered for a moment, at most ~60 a second
/// (typing echo is drawn at once).
const OUTPUT_GATHER: Duration = Duration::from_millis(3);
const OUTPUT_FRAME: Duration = Duration::from_millis(16);

fn no_activate() -> bool {
    std::env::var_os("RING_NO_ACTIVATE").is_some()
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn show_text_file(name: &str, text: &str) {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster");
    let path = dir.join(name);
    match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)) {
        Ok(()) => open_path(&path, true),
        Err(e) => eprintln!("ring: {}: {e}", path.display()),
    }
}
/// The sidebar's narrowest width, in interface columns.
const SIDEBAR_MIN: f64 = 10.0;

/// What a drag of the sidebar's edge does.
#[derive(Debug, PartialEq)]
enum SideDrag {
    /// Set the width from the mouse.
    Width,
    /// Hold still: shown and pressed against its narrowest, or folded and
    /// not pulled out far enough yet.
    Stay,
    /// Fold it away.
    Fold,
}

/// A drag of the sidebar's edge to `raw` columns from the window edge,
/// for a sidebar `cols` wide (0 = folded). Past its narrowest it holds,
/// then folds at half of that; a folded one comes out once pulled to half.
fn sidebar_drag_step(cols: usize, raw: f64) -> SideDrag {
    let half = SIDEBAR_MIN / 2.0;
    match (cols, raw) {
        (0, r) if r < half => SideDrag::Stay,
        (0, _) => SideDrag::Width,
        (_, r) if r < half => SideDrag::Fold,
        _ => SideDrag::Width,
    }
}

/// Copies `text` (pbcopy on macOS, wl-copy/xclip/xsel on Linux).
fn pbcopy(text: &str) {
    let Some(mut cmd) = os::clipboard_command(false) else {
        return;
    };
    match cmd.stdin(Stdio::piped()).spawn() {
        Ok(mut child) => {
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
        Err(e) => eprintln!("ring: pbcopy: {e}"),
    }
}

/// Writes text for `write_*_file` to a new file in the cache folder.
fn write_temp_file(what: WriteWhat, text: &str) -> Option<PathBuf> {
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster")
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
            eprintln!("ring: {}: {e}", path.display());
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

/// A macOS notification (OSC 9 / 777, agents). Only from Ringmaster.app; run
/// unbundled, the Dock bounce (request_user_attention) is all you get.
fn notify(title: &str, body: &str) {
    if !os::notify(title, body) {
        eprintln!("ring: notification (needs Ringmaster.app): {title}: {body}");
    }
}

fn frame_file() -> Option<std::ffi::OsString> {
    std::env::var_os("RING_FRAME_PNG")
}

/// `RING_FRAME_PNG=file.png` (with `RING_RENDERER=cpu`): each frame as a
/// picture, replacing the one before.
fn save_frame(path: &std::path::Path, px: &[u32], w: usize, h: usize) -> Result<(), String> {
    let part = path.with_extension("part");
    let file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let bytes: Vec<u8> = px
        .iter()
        .take(w * h)
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    let mut out = enc.write_header().map_err(|e| e.to_string())?;
    out.write_image_data(&bytes).map_err(|e| e.to_string())?;
    out.finish().map_err(|e| e.to_string())?;
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

fn pbpaste() -> Option<String> {
    let out = os::clipboard_command(true)?.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.is_empty() { None } else { Some(text) }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.wins.is_empty() {
            return;
        }
        // Which agents are installed, for the "+" menu (in the background:
        // a login shell takes a moment).
        let found = self.agents_found.clone();
        let login_path = self.login_path.clone();
        let mut sh = shell::resolve_shell(&self.user.config.shell);
        if !sh
            .file_name()
            .is_some_and(|n| matches!(n.to_str(), Some("zsh" | "bash" | "sh")))
        {
            sh = PathBuf::from("/bin/zsh");
        }
        self.set_usage_wanted();
        let proxy = self.proxy.clone();
        usage::spawn_poller(
            self.usage_wanted.clone(),
            sh.to_string_lossy().into_owned(),
            move |list| proxy.send_event(UserEvent::Usage(list)).is_ok(),
        );
        std::thread::spawn(move || {
            let (list, path) = agents::installed(&sh.to_string_lossy(), Duration::from_secs(8));
            if let (Ok(mut p), Some(path)) = (login_path.lock(), path) {
                chat::history::use_path(&path);
                *p = Some(path);
            }
            if let Ok(mut f) = found.lock() {
                *f = Some(list);
            }
        });
        let proxy = std::sync::Mutex::new(self.proxy.clone());
        os::on_reopen(move || {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Reopen);
            }
        });
        let proxy = std::sync::Mutex::new(self.proxy.clone());
        os::on_notification(move |action, target| {
            let Ok(p) = proxy.lock() else { return };
            if let Some(id) = target.strip_prefix("peer:").and_then(|n| n.parse().ok()) {
                let _ = p.send_event(UserEvent::PeerNotice(action.to_string(), id));
            } else if let Ok(pane) = target.parse() {
                let _ = p.send_event(UserEvent::Notice(action.to_string(), pane));
            }
        });
        startup_mark("resumed: threads started");
        self.update_idle_core();
        startup_mark("core version check");
        // Ringmaster ran here before (for the welcome / What's New).
        let used_before = projects::path().exists() || session::path().exists();
        let restored = session::enabled(&self.user.config.window_save_state)
            .then(session::take)
            .flatten()
            .is_some_and(|s| self.restore_session(event_loop, s));
        startup_mark("session restore");
        let cwd = self.user.config.start_dir();
        let opened = if restored {
            Ok(())
        } else {
            self.open_window(event_loop, cwd, None).map(|_| ())
        };
        match opened {
            Ok(_) => {
                startup_mark("first window open");
                self.theme_name = self.configured_theme();
                self.install_menu_bar();
                startup_mark("menu bar");
                self.register_globals();
                self.start_status_command();
                self.hold_awake();
                self.place_saved_projects();
                startup_mark("saved projects");
                self.open_launch_presets(event_loop, restored);
                self.launch_notice(used_before);
                self.check_core_after_launch(event_loop);
                startup_mark("core check");
                // Hooks, status line and skills installed while the app
                // was called Silk become Ringmaster's.
                match daemon::integration::migrate_from_silk() {
                    Ok(Some(done)) => eprintln!("ring: {done}"),
                    Ok(None) => {}
                    Err(e) => eprintln!("ring: Claude Code integration: {e}"),
                }
                // Hooks from an older Ringmaster get the events added since
                // (PermissionRequest: tell the user right when Claude asks).
                match daemon::integration::refresh_hooks() {
                    Ok(Some(done)) => eprintln!("ring: {done}"),
                    Ok(None) => {}
                    Err(e) => eprintln!("ring: Claude Code hooks: {e}"),
                }
                startup_mark("integrations");
            }
            Err(e) => {
                eprintln!("ring: {e}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Repositories(wid, sid, result) => {
                let Some(w) = self.wins.get_mut(&wid).filter(|w| {
                    w.book.current_space() == sid && w.palette.is_none() && w.popup.is_none()
                }) else {
                    return;
                };
                match result {
                    Ok(paths) if !paths.is_empty() => {
                        let root = w.space_cwd(sid).unwrap_or_default();
                        let places = paths
                            .into_iter()
                            .map(|path| palette::Place {
                                tab: None,
                                title: path
                                    .strip_prefix(&root)
                                    .unwrap_or(&path)
                                    .display()
                                    .to_string(),
                                detail: path.display().to_string(),
                                to: sidebar::Click::Member(sid, path),
                                icon: None,
                            })
                            .collect();
                        w.palette = Some(palette::Palette::goto(places));
                        w.window.request_redraw();
                    }
                    Ok(_) => self.push_toast(
                        "Repositories".into(),
                        "No nested repositories found".into(),
                        "idle",
                        None,
                    ),
                    Err(e) => self.error_toast("Repositories", &e),
                }
            }
            UserEvent::GitSync(wid, plans) => {
                let title = plans.first().map_or("Git", |p| p.action.label());
                self.run_local(wid, title, move || gitreview::run_all(&plans));
            }
            UserEvent::CommitStaged(wid, batch, message) => {
                self.run_local(wid, "Git commit", move || batch.commit(&message));
            }
            UserEvent::LocalOperation(wid, title, result) => {
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.refresh_panels();
                    // A push starts its checks again.
                    if let Some(v) = &w.changes {
                        let several = v.repos.iter().map(|r| &r.path);
                        v.root
                            .iter()
                            .chain(several)
                            .for_each(|r| pr::brief::forget(r));
                    }
                    // In the window that started it, not the front one.
                    let prev = self.active;
                    self.active = Some(wid);
                    match result {
                        Ok(body) => self.push_toast(title.into(), body, "done", None),
                        Err(e) => self.error_toast(title, &e),
                    }
                    self.active = prev;
                }
            }
            UserEvent::IndexChanged(wid, result) => {
                if let Some(w) = self.wins.get_mut(&wid) {
                    w.refresh_panels();
                    if let Err(e) = result {
                        let prev = self.active;
                        self.active = Some(wid);
                        self.error_toast("Git", &e);
                        self.active = prev;
                    }
                }
            }
            UserEvent::FileResults(wid, guard, result) => {
                let Some(w) = self.wins.get_mut(&wid) else {
                    return;
                };
                let Some(v) = w.files.as_mut() else { return };
                if guard.upgrade().is_none() {
                    return;
                }
                v.search = None;
                match result {
                    Ok(rows) => {
                        let query = v
                            .browsers
                            .get(&w.book.current_space())
                            .map(|b| b.filter.as_str())
                            .unwrap_or_default();
                        v.note = format!(
                            "{}{} · {}",
                            rows.len(),
                            if rows.len() == 3000 { "+" } else { "" },
                            query
                        );
                        v.selected = v.selected.min(rows.len().saturating_sub(1));
                        v.scroll = v.scroll.min(v.selected);
                        v.rows = rows;
                        if let Some(changes) = &w.changes {
                            panels::mark_files(&mut v.rows, &changes.rows);
                        }
                    }
                    Err(e) => v.note = e,
                }
                w.window.request_redraw();
            }
            UserEvent::PrepareWorkspace(wid, request) => self.start_workspace(wid, request),
            UserEvent::WorkspaceCreated(wid, mut request, result) => {
                self.workspace_busy.remove(&wid);
                if !self.wins.contains_key(&wid) {
                    return;
                }
                let previous = self.active;
                self.active = Some(wid);
                match result {
                    Ok(path) => {
                        request.preset.dir = path.to_string_lossy().into_owned();
                        let saved = if request.save {
                            match presets::save(&request.preset) {
                                Ok(_) => Some(request.preset.name.clone()),
                                Err(e) => {
                                    self.error_toast("Couldn't save preset", &e);
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        if self.open_space_from(&request.preset, saved.as_deref()) {
                            if let Some(w) = win!(self) {
                                let parent = request.parent.filter(|p| w.book.space(*p).is_some());
                                let sid = w.book.current_space();
                                if let Some(s) = w.book.space_mut(sid) {
                                    s.parent = parent;
                                }
                            }
                            self.workspace_retry.remove(&wid);
                            if let Some(text) = request.draft.take() {
                                self.put_draft(text);
                            }
                            if let Why::Fork(fork) = std::mem::take(&mut request.why) {
                                let branch = request.branch.clone().unwrap_or_default();
                                let at = Some(path.join(&fork.sub))
                                    .filter(|d| d.is_dir())
                                    .unwrap_or_else(|| path.clone());
                                let task = agenttask::fork_prompt(
                                    &fork.from,
                                    &at,
                                    &branch,
                                    &fork.base,
                                    &fork.transcript,
                                );
                                if let Err(e) = self.start_agent_task(&fork.agent, task, at) {
                                    self.error_toast("Fork agent", &e);
                                }
                            }
                            self.push_toast(
                                "Workspace ready".into(),
                                path.display().to_string(),
                                "done",
                                None,
                            );
                            if !request.skipped.is_empty() {
                                self.push_toast(
                                    "Not shared yet".into(),
                                    format!(
                                        "Missing in the source checkout: {}",
                                        request.skipped.join(", ")
                                    ),
                                    "done",
                                    None,
                                );
                            }
                        } else {
                            self.workspace_retry.insert(wid, request);
                        }
                    }
                    Err(e) => {
                        self.error_toast("Workspace preparation failed", &format!("{e}. Use Retry Workspace Setup from the command palette. The checkout is kept."));
                        self.workspace_retry.insert(wid, request);
                    }
                }
                self.active = previous
                    .filter(|id| self.wins.contains_key(id))
                    .or(Some(wid));
            }
            UserEvent::ArchiveSpace(wid, sid, preset, empty) => {
                self.archive_confirmed(event_loop, wid, sid, &preset, empty);
            }
            UserEvent::PtyOutput(id, bytes) => self.on_pty_output(id, &bytes),
            UserEvent::PtyExited(id) => self.close_pane(event_loop, id, false),
            UserEvent::Reopen => self.on_reopen(event_loop),
            UserEvent::Notice(action, pane) => self.on_notice(&action, pane),
            UserEvent::ChatSessions(wid, list) => self.on_chat_sessions(wid, list),
            UserEvent::ProjectFiles(wid, root, f) => self.on_project_files(wid, root, f),
            UserEvent::SwitchToChat(pane, args) => {
                if self.activate_pane_window(pane) {
                    self.switch_view(pane, Some(args));
                }
            }
            UserEvent::ChatFile(pane, path) => {
                if self.activate_pane_window(pane) {
                    self.chat_attach(pane, &path);
                }
            }
            UserEvent::Dictation(run, news) => self.on_dictation(run, news),
            UserEvent::DictationLanguages(list) => self.on_dictation_languages(list),
            UserEvent::PeerNotice(action, id) => self.answer_peer(id, &action),
            UserEvent::StopTerminals(ids) => self.stop_terminals(&ids),
            UserEvent::Do(action, t) => self.do_action(event_loop, &action, t.as_deref()),
            UserEvent::WindowQuery(q) => {
                let state = self.window_state();
                if let Some(c) = &self.core {
                    drop(c.request(daemon::proto::Op::WindowState { q, state }));
                }
            }
            UserEvent::TrustQuery(q, dir, summary, schedule) => {
                self.ask_trust(q, &dir, &summary, &schedule)
            }
            UserEvent::CommitDraft(wid, sid, result) => self.commit_drafted(wid, sid, result),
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
            UserEvent::WorktreeSeen(wid, seen) => self.confirm_delete_worktree(wid, seen),
            UserEvent::DeleteWorktree(wid, doomed) => {
                self.delete_worktree(event_loop, wid, doomed);
            }
            UserEvent::Cleaned(r) => self.cleaned(event_loop, r),
            UserEvent::TornDown(wid, doomed, r) => self.torn_down(event_loop, wid, doomed, r),
            UserEvent::WorktreeDeleted(r) => match r {
                Ok(text) => self.push_toast("Worktree deleted".into(), text, "done", None),
                Err(e) => self.error_toast("The worktree stays", &e),
            },
            UserEvent::FolderPicked(wid, path) => {
                if let Some(w) = self.wins.get_mut(&wid)
                    && let Some(f) = &mut w.cmd_form
                {
                    let home = dirs::home_dir().unwrap_or_default();
                    f.folder.query = spaceform::tilde(&path, &home);
                    f.folder.cursor = f.folder.query.len();
                    f.focus = quickcmd::Field::Open;
                    w.window.request_redraw();
                }
                if let Some(w) = self.wins.get_mut(&wid)
                    && let Some(f) = &mut w.space_form
                {
                    let home = dirs::home_dir().unwrap_or_default();
                    f.folder.query = spaceform::tilde(&path, &home);
                    f.folder.cursor = f.folder.query.len();
                    f.focus = spaceform::Field::Agent;
                    f.moved();
                    f.refresh_refs();
                    w.window.request_redraw();
                }
            }
            UserEvent::Usage(list) => {
                self.usage = list;
                self.redraw_all();
            }
            UserEvent::StatusText(generation, text) => {
                let current = self.status_gen.load(std::sync::atomic::Ordering::SeqCst);
                if generation == current && text != self.status_command {
                    self.status_command = text;
                    self.redraw_all();
                }
            }
            UserEvent::SetSpaceName(id, name) => {
                // The space shown when the user was asked.
                if let Some(w) = self.wins.get_mut(&id) {
                    let sid = w.book.current_space();
                    if let Some(sp) = w.book.space_mut(sid) {
                        sp.name = name;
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
            UserEvent::UpdateChecked(found, manual) => self.update_checked(found, manual),
            // `about_to_wait` takes what the view heard.
            UserEvent::Web => {}
            UserEvent::PullRequest => self.redraw_all(),
            UserEvent::BranchNamed(root, old, name) => self.on_branch_named(&root, &old, name),
            UserEvent::PullRepair(pane, found) => self.on_pull_repair(pane, found),
            UserEvent::Ports(found) => {
                if self.glance.found(found, Instant::now()) {
                    self.redraw_all();
                }
            }
            UserEvent::Resources(text) => {
                if self.glance.total != text {
                    self.glance.total = text;
                    self.redraw_all();
                }
            }
            UserEvent::WorkBranches(root, list) => {
                if let Some(s) = self.sources.as_mut().filter(|s| s.root == root) {
                    s.branches = list;
                }
                self.fill_sources();
            }
            UserEvent::WorkOnline(root, found) => {
                let said = found.map(|list| {
                    self.online.insert(root.clone(), list);
                });
                if let Some(s) = self.sources.as_mut().filter(|s| s.root == root) {
                    s.online = Some(said);
                    // Known by now, whoever it is.
                    s.service = pr::hub::guess(&root);
                }
                self.fill_sources();
            }
            UserEvent::WorkFound(wid, root, found, agent) => {
                if self.wins.contains_key(&wid) {
                    self.active = Some(wid);
                    match found {
                        Ok(item) => self.work_on(&root, &item, agent.as_deref()),
                        Err(e) => self.error_toast("New worktree", &e),
                    }
                }
            }
            UserEvent::UpdateInstalled(done) => self.update_installed(event_loop, done),
            UserEvent::TemplateStarted(id, wid, cwd, space) => {
                self.template_started(id, wid, cwd, space)
            }
            UserEvent::WentOn(w) => self.went_on(*w),
            UserEvent::CoreGone => {
                eprintln!("ring: lost the connection to the core");
                self.core = None;
                self.core_awake = false;
                // Its terminals are gone with it: close their panes like
                // exited shells instead of leaving frozen screens.
                let dead: Vec<PaneId> = self
                    .wins
                    .values()
                    .flat_map(|w| w.panes.iter())
                    .filter(|(_, p)| p.pty.core_id().is_some())
                    .map(|(id, _)| *id)
                    .collect();
                self.stash.retain(|_, st| st.pane.pty.core_id().is_none());
                self.tab_stash
                    .retain(|_, st| st.panes.iter().all(|(_, p)| p.pty.core_id().is_none()));
                for id in dead {
                    self.close_pane(event_loop, id, false);
                }
                if std::mem::take(&mut self.restart_after_core) {
                    // Restart Core: wait for the old one to go, then a new
                    // terminal starts the current version.
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while daemon::connect_existing().is_some() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    self.perform(event_loop, &Action::NewTab);
                } else if !self.wins.is_empty() {
                    self.error_toast(
                        "Lost the Ringmaster core",
                        "Its terminals ended; new ones start a new core.",
                    );
                }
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
        let pressed = ElementState::Pressed;
        if matches!(event, WindowEvent::MouseInput { state, .. } if state == pressed) {
            self.press_at = Some(Instant::now());
        }
        self.tip_event(&event);
        match event {
            WindowEvent::CloseRequested => {
                // The red button closes this tab (asking first if needed).
                self.perform(event_loop, &Action::CloseTab(CloseTabMode::This));
            }
            WindowEvent::Resized(_) => {
                self.resize_deadline = Some(Instant::now() + RESIZE_SETTLE);
                if let Some(w) = win!(self) {
                    w.resized_at = Some(Instant::now());
                    w.remember_frame();
                    w.window.request_redraw();
                }
            }
            WindowEvent::Moved(_) => {
                if let Some(w) = win!(self) {
                    w.remember_frame();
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
                // ⌥ while dragging a pane turns the drop into "float here".
                if self.ui_drag.as_ref().is_some_and(|d| d.moving) {
                    self.drag_ui();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.key_at = Some(Instant::now());
                self.on_key(event_loop, &event)
            }
            WindowEvent::CursorMoved { position, .. } => self.on_mouse_move(position),
            // Files dragged in from Finder: their paths are typed into the
            // terminal under the mouse (else the focused one).
            WindowEvent::DroppedFile(path) => {
                if self.drop_in_files(&path) {
                    return;
                }
                let target = win_ref!(self).and_then(|w| {
                    w.pane_at(self.mouse.x, self.mouse.y)
                        .map(|(id, _)| id)
                        .or(Some(w.focused))
                });
                if let Some(id) = target {
                    self.settle_dictation();
                    self.insert_path(id, &path);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Right,
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                if !self.on_other_button(mouse_button::RIGHT, pressed) && pressed {
                    self.on_right_click();
                    #[cfg(not(target_os = "macos"))]
                    if let Some(entries) = menu::take_drawn() {
                        self.place_popup(entries, true, None);
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Middle,
                ..
            } => {
                if state == ElementState::Pressed
                    && let Some((_, ui)) = self.ui_hit()
                {
                    self.ui_click(event_loop, ui, true);
                } else {
                    self.on_other_button(mouse_button::MIDDLE, state == ElementState::Pressed);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => {
                    self.dictation_press();
                    let in_files = matches!(
                        self.ui_hit(),
                        Some((_, Ui::Files(_) | Ui::PanelRow(panels::Kind::Files, _)))
                    );
                    if !in_files
                        && let Some(w) = win!(self)
                        && let Some(v) = w.files.as_mut()
                    {
                        v.keyboard = false;
                    }
                    if self.over_sidebar_edge() {
                        self.sidebar_drag = true;
                        self.side_drag_from = win_ref!(self).map_or(0, |w| w.sidebar_cols);
                    } else if let Some((index, _)) = self.divider_under_mouse() {
                        self.split_drag = Some(index);
                    } else if let Some((r, ui)) = self.ui_hit()
                        && matches!(ui, Ui::GripCorner(_))
                    {
                        self.grab_ui(&ui, r);
                    } else if let Some(id) = self.float_corner_under_mouse() {
                        let at = (self.mouse.x, self.mouse.y);
                        self.ui_drag = Some(UiDrag {
                            grab: Grab::Corner(id),
                            start: at,
                            last: at,
                            moving: false,
                            origin: Rect::default(),
                            click: None,
                        });
                        if let Some(w) = win!(self) {
                            w.set_focus(id);
                        }
                    } else if let Some((r, ui)) = self.ui_hit() {
                        if !self.grab_ui(&ui, r) {
                            self.ui_click(event_loop, ui, false);
                        }
                    } else {
                        self.on_mouse_press();
                    }
                }
                ElementState::Released if self.ui_drag.is_some() => self.drop_ui(event_loop),
                ElementState::Released if self.sidebar_drag || self.split_drag.is_some() => {
                    if self.sidebar_drag {
                        // The width (and a sidebar pulled back out) last.
                        let shown = win_ref!(self).map(|w| w.sidebar_cols);
                        if let Some(cols) = shown.filter(|c| *c > 0) {
                            self.remember_sidebar_width(cols);
                            self.remember_sidebar(true);
                        }
                    }
                    self.sidebar_drag = false;
                    self.split_drag = None;
                    self.resize_deadline = Some(Instant::now());
                }
                ElementState::Released => self.on_mouse_release(),
            },
            WindowEvent::MouseWheel { delta, .. } => self.on_wheel(delta),
            WindowEvent::Occluded(hidden) => {
                if let Some(w) = win!(self) {
                    // Frames that go to a file are seen all the same.
                    w.occluded = hidden && frame_file().is_none();
                    if !hidden {
                        w.window.request_redraw();
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                self.sync_browsers();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_projects(false);
        self.sync_browsers();
        // The window that recorded a key was closed or left: menus and
        // hotkeys work again.
        self.set_recording();
        // A program that takes ⌘ keys (`ring edit`) got or lost the focus:
        // menu shortcuts would eat its keys before the window sees them.
        let program_keys = self
            .key_win
            .and_then(|id| self.wins.get(&id))
            .and_then(|w| w.panes.get(&w.focused))
            .is_some_and(|p| p.term.takes_cmd_keys() || p.term.chat.is_some());
        if program_keys != self.program_keys {
            self.program_keys = program_keys;
            self.install_menu_bar();
        }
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
        let toasts_before = self.toasts.len();
        self.toasts.retain(|t| t.until > now);
        if self.toasts.len() != toasts_before {
            self.redraw_all();
        }
        let toast_wake = self.toasts.iter().map(|t| t.until).min();
        let due: Vec<PaneId> = self
            .dialog_due
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.dialog_due.remove(&id);
            self.check_dialog(id);
        }
        let dialog_wake = self.dialog_due.values().min().copied();
        let typed_wake = [
            self.flush_typed(now),
            self.flush_drafts(now),
            self.keep_drafts(now, false),
            self.dictation_tick(now),
        ]
        .into_iter()
        .flatten()
        .min();
        // Open panels follow the files: re-read every 2 seconds.
        let has_panel = |w: &Win| w.files.is_some() || w.changes.is_some();
        let panel_wake = self.wins.values().any(has_panel).then(|| {
            if self.panel_at.is_none_or(|t| now >= t) {
                for w in self.wins.values_mut().filter(|w| has_panel(w)) {
                    w.reload_panels(true);
                }
                self.panel_at = Some(now + Duration::from_secs(2));
            }
            self.panel_at.unwrap_or(now)
        });
        // A clock in the tab row moves on each minute.
        let clock_wake = self.user.config.tab_bar_status.contains("time").then(|| {
            let into = unix_now().rem_euclid(60) as u64;
            let at = now + Duration::from_secs(60 - into);
            if self.clock_at.is_some_and(|t| now >= t) {
                self.redraw_all();
            }
            self.clock_at = Some(at);
            at
        });
        // The Dock icon counts agents that need you.
        let need = self
            .open_windows()
            .flat_map(|(_, w)| w.panes.values())
            .filter(|p| p.badge().is_some_and(|b| b.0 >= 3))
            .count();
        if need != self.dock_badge {
            self.dock_badge = need;
            os::set_dock_badge((need > 0).then(|| need.to_string()).as_deref());
        }
        // Animate only windows whose last frame contains a spinner.
        let visible = |w: &Win| {
            !w.occluded
                && !w.retired
                && w.closed_until.is_none()
                && w.window.is_visible() != Some(false)
        };
        let spin = self.wins.values().any(|w| visible(w) && w.spins);
        if animation_due(now, spin, &mut self.spin_drawn, Duration::from_millis(100)) {
            for w in self.wins.values().filter(|w| visible(w) && w.spins) {
                w.window.request_redraw();
            }
        }
        let spin_at = self.spin_drawn;
        // Kitty animations play in the panes shown (hidden tabs wait).
        let anim_wake = {
            let ms = self.started.elapsed().as_millis() as u64;
            let mut next: Option<u64> = None;
            for w in self.wins.values_mut().filter(|w| visible(w)) {
                let shown: Vec<PaneId> = w.rects().into_iter().map(|(id, _)| id).collect();
                let mut redraw = false;
                for id in shown {
                    let Some(p) = w.panes.get_mut(&id) else {
                        continue;
                    };
                    if !p.term.graphics.animating() {
                        continue;
                    }
                    let (changed, due) = p.term.graphics.tick(ms);
                    redraw |= changed;
                    if let Some(d) = due {
                        next = Some(next.map_or(d, |n| n.min(d)));
                    }
                }
                if redraw {
                    w.window.request_redraw();
                }
            }
            next.map(|d| self.started + Duration::from_millis(d.max(ms + 1)))
        };
        // The sidebar's view of the core: on events, and every few seconds
        // while shown (folders change without events).
        let glance_wake = self.glance_at_programs(now);
        let pulls_wake = self.glance_at_pulls(now);
        let tip_wake = self.tip_tick(now);
        self.glance_at_limits(now);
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
        // A `light:…,dark:…` theme follows the macOS appearance.
        let cfg = &self.user.config;
        let follows =
            !self.theme_picked && config::theme_follows_system(&cfg.theme, cfg.theme_follow_system);
        if follows && now >= self.theme_check_at {
            self.theme_check_at = now + Duration::from_secs(2);
            if os::system_dark() != self.dark_seen {
                let name = self.configured_theme();
                self.apply_theme(name);
            }
        }
        // A selection dragged past a pane's edge scrolls the view.
        if self.sel_scroll_at.is_some_and(|t| now >= t) {
            self.sel_scroll_at = None;
            if let Some((id, _)) = self.drag {
                let dir = self.sel_point(id, self.sel_by).map_or(0, |(_, d)| d);
                if dir != 0 {
                    if let Some(p) = win!(self).and_then(|w| w.panes.get_mut(&id)) {
                        p.term.scroll_view(dir);
                    }
                    self.update_drag_selection();
                    self.sel_scroll_at = Some(now + SEL_SCROLL);
                }
            }
        }
        // Restored windows going full screen.
        let mut fullscreen_wake: Option<Instant> = None;
        for w in self.wins.values_mut() {
            match w.fullscreen_at {
                Some(t) if t <= now => {
                    w.fullscreen_at = None;
                    if w.window.fullscreen().is_none() {
                        w.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                    }
                }
                Some(t) => fullscreen_wake = Some(fullscreen_wake.map_or(t, |a| a.min(t))),
                None => {}
            }
        }
        // Panels coming in (appear animations), terminal output to show.
        let mut appear_wake: Option<Instant> = None;
        for w in self.wins.values_mut() {
            match w.output_next {
                Some(t) if t <= now => {
                    w.output_next = None;
                    w.window.request_redraw();
                }
                Some(t) => appear_wake = Some(appear_wake.map_or(t, |a| a.min(t))),
                None => {}
            }
            if w.occluded || w.retired || w.closed_until.is_some() {
                w.appear_next = None;
            }
            match w.appear_next {
                Some(t) if t <= now => {
                    w.appear_next = None;
                    w.window.request_redraw();
                }
                Some(t) => appear_wake = Some(appear_wake.map_or(t, |a| a.min(t))),
                None => {}
            }
        }
        // A newer Ringmaster: looked for at launch and once a day.
        if !self.user.config.update_check {
            self.update_next = None;
        } else if self.update_next.is_none() {
            self.update_next = Some(now + Duration::from_secs(5));
        }
        if self.update_next.is_some_and(|t| now >= t) {
            self.update_next = Some(now + Duration::from_secs(24 * 3600));
            self.check_updates(false);
        }
        self.clean_tick(now);
        let wake = [
            self.update_next,
            self.clean_next,
            follows.then_some(self.theme_check_at),
            self.sel_scroll_at,
            fullscreen_wake,
            appear_wake,
            self.resize_deadline,
            blinking.map(|_| self.blink_at),
            expiry,
            self.core_refresh_at.filter(|_| sidebar_shown),
            toast_wake,
            dialog_wake,
            spin_at,
            clock_wake,
            panel_wake,
            typed_wake,
            anim_wake,
            glance_wake,
            pulls_wake,
            tip_wake,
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

const HELP: &str = "Ringmaster: a terminal for macOS

Usage: ring [command]

Commands:
  +list-themes   show built-in and your themes
  +list-fonts    show monospace fonts you can use in font_family
  +show-config   print the default config.toml with all options
  +version       print the version
  --help         this text

  run, ls, read, send, wait, attach...   terminals that keep running
                 (ring --help shows them all)

Config: ~/.config/ringmaster/ (Cmd+, in Ringmaster creates and opens it)";

/// Handles `ring +something`. Returns true if Ringmaster should exit after it.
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
        "+version" | "--version" | "-V" => println!("ring {}", env!("CARGO_PKG_VERSION")),
        "--help" | "-h" | "+help" => println!("{HELP}\n\n{}", daemon::cli::HELP),
        other => {
            eprintln!("ring: unknown command `{other}`\n\n{HELP}");
            std::process::exit(2);
        }
    }
    true
}

fn main() {
    startup_mark("main");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "checkpoint") {
        std::process::exit(checkpoint::cli(&args[1..]));
    }
    if args.first().is_some_and(|s| s == "markdown") {
        std::process::exit(markdown::run(&args[1..]));
    }
    // The editor runs alone in its pane: nothing else of Ringmaster starts.
    if args.first().map(String::as_str) == Some("edit") {
        std::process::exit(editor::run(&args[1..]));
    }
    let screen: Option<fn(&[String]) -> i32> = match args.first().map(String::as_str) {
        Some("view") => Some(viewer::run),
        Some("review") => Some(review::run),
        Some("conflicts") => Some(conflicts::run),
        Some("worktrees") => Some(trees::run),
        Some("top") => Some(top::run),
        Some("schedules") => Some(schedules::run),
        Some("spending") => Some(spending::run),
        Some("extensions") => Some(extensions::run),
        Some("helpers") => Some(helpers::run),
        Some("pr") => Some(pr::run),
        _ => None,
    };
    if let Some(run) = screen {
        // Opened by the window: an error would close the tab at once.
        let hold = args.get(1).is_some_and(|a| a == editor::HOLD_ERRORS);
        let code = run(&args[1 + usize::from(hold)..]);
        if hold && code != 0 {
            editor::wait_for_key();
        }
        std::process::exit(code);
    }
    if args.first().map(String::as_str) == Some("browse") {
        std::process::exit(browser::run(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("chat") {
        std::process::exit(chat::host::run(&args[1..]));
    }
    // Folders from when the app was Silk move first (CLI calls too).
    rename::migrate();
    if let Some(code) = daemon::cli::run(&args) {
        std::process::exit(code);
    }
    if run_cli(&args) {
        return;
    }

    // Ringmaster installs its own menu bar (see menu.rs) instead of winit's.
    // RING_NO_ACTIVATE=1 starts Ringmaster without taking the focus from the
    // app in front (for looking at it in tests while someone works).
    let activate = !no_activate();
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    builder
        .with_default_menu(false)
        .with_activate_ignoring_other_apps(activate);
    #[cfg(not(target_os = "macos"))]
    let _ = activate;
    let event_loop = match builder.build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ring: event loop: {e}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    #[cfg(target_os = "macos")]
    {
        let proxy = std::sync::Mutex::new(event_loop.create_proxy());
        muda::MenuEvent::set_event_handler(Some(move |event: muda::MenuEvent| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Menu(event.id));
            }
        }));
    }
    startup_mark("event loop");
    let mut app = App::new(event_loop.create_proxy());
    startup_mark("App::new (config, themes)");
    uifont::set_font(&app.user.config.font_family);
    startup_mark("interface font");
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("ring: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_drop_lands_by_item_middles() {
        let r = |x, w| Rect { x, y: 0, w, h: 10 };
        // claude [0, 40), codex [50, 70), agy [80, 160)
        let items = [
            (r(0, 40), "claude"),
            (r(50, 20), "codex"),
            (r(80, 80), "agy"),
        ];
        let shown = ["claude", "codex", "agy"];
        let at = |id, x| usage_drop_index(&items, &shown, id, x);
        assert_eq!(at("agy", 5), Some(0), "before claude's middle");
        assert_eq!(at("agy", 30), Some(1), "past claude's middle");
        assert_eq!(at("claude", 65), Some(1), "past codex's middle");
        assert_eq!(at("claude", 500), Some(2), "past the end");
        assert_eq!(at("codex", 0), Some(0));
        assert_eq!(usage_drop_index(&[], &shown, "agy", 3), None);
    }

    #[test]
    fn shell_prompt_output_needs_no_dialog_timer_but_agent_reports_and_commands_do() {
        let mut term = Term::new(80, 24, 100);
        let mut parser = Parser::new();
        assert!(
            dialog_check_needed(&term, false),
            "no shell integration: keep detecting agents"
        );
        parser.advance(&mut term, b"\x1b]133;A\x07prompt output");
        assert!(!dialog_check_needed(&term, false));
        assert!(
            dialog_check_needed(&term, true),
            "an existing screen dialog must be restored"
        );
        parser.advance(&mut term, b"\x1b]7501;state=working:app=codex\x07");
        assert!(
            dialog_check_needed(&term, false),
            "a report in this chunk takes precedence"
        );
        term.requests.clear();
        parser.advance(&mut term, b"\x1b]133;C\x07program output");
        assert!(dialog_check_needed(&term, false));
    }

    #[test]
    fn inactive_animation_has_no_wake_and_reactivation_does_not_catch_up() {
        let now = Instant::now();
        let period = Duration::from_millis(100);
        let mut next = Some(now - period);
        assert!(!animation_due(now, false, &mut next, period));
        assert_eq!(next, None);
        assert!(animation_due(now, true, &mut next, period));
        assert_eq!(next, Some(now + period));
        for ms in 1..100 {
            assert!(!animation_due(
                now + Duration::from_millis(ms),
                true,
                &mut next,
                period
            ));
            assert_eq!(
                next,
                Some(now + period),
                "events must not postpone animation"
            );
        }
        assert!(animation_due(now + period * 50, true, &mut next, period));
        assert_eq!(next, Some(now + period * 51));
    }

    #[test]
    fn ports_are_looked_for_after_output() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut g = Glance::default();
        g.printed(start);
        g.printed(at(500));
        assert_eq!(g.ports_due, Some(start + PORTS_SOON), "the first counts");
        // Looked at; much is printed.
        g.ports_due = None;
        g.ports_seen = Some(at(700));
        g.printed(at(800));
        assert_eq!(g.ports_due, Some(at(700) + PORTS_EVERY));
        // Nothing there: nobody looks again until something is printed.
        g.ports_due = None;
        assert!(!g.found(Vec::new(), at(900)) && g.ports_due.is_none());
        let server = procs::Port {
            number: 3000,
            pid: 7,
            open: false,
        };
        assert!(g.found(vec![(1, server)], at(900)));
        assert!(!g.found(vec![(1, server)], at(901)));
        assert_eq!(g.ports_due, Some(at(900) + PORTS_AGAIN));
        g.printed(at(60_000));
        assert!(g.ports_due < Some(at(60_000)), "a due look stays");
    }

    #[test]
    fn a_floated_pane_lands_under_the_mouse_inside_the_area() {
        let area = Rect {
            x: 100,
            y: 50,
            w: 1000,
            h: 500,
        };
        let r = float_rect(area, 600.0, 300.0, 40);
        assert_eq!((r.w, r.h), (600, 300));
        assert_eq!(r.x, 300, "centered on x");
        assert_eq!(r.y, 250, "header under y (280) but kept inside");
        let r = float_rect(area, 600.0, 100.0, 40);
        assert_eq!(r.y, 80, "header under y");
        // Near the corners it stays inside.
        let r = float_rect(area, 0.0, 0.0, 40);
        assert_eq!((r.x, r.y), (100, 50));
        let r = float_rect(area, 5000.0, 5000.0, 40);
        assert_eq!((r.x + r.w, r.y + r.h), (1100, 550));
    }

    /// Without a locale (a Dock launch) the clipboard tools turned
    /// non-ASCII text into `?`. Each direction is checked against a tool
    /// run with a known UTF-8 locale. Uses the font pasteboard, not the
    /// user's clipboard.
    #[test]
    #[cfg(target_os = "macos")]
    fn clipboard_tools_keep_non_ascii_text() {
        let text = "привет, мир — ✓ 日本";
        // `ours`: a Dock launch (no environment) plus our locale fix.
        let tool = |name: &str, ours: bool| {
            let mut c = Command::new(format!("/usr/bin/{name}"));
            c.env_clear().args(["-pboard", "font"]);
            if ours {
                c.env("LC_ALL", "en_US.UTF-8");
            } else {
                c.env("LANG", "en_US.UTF-8");
            }
            c
        };
        let copy = |ours: bool| {
            let mut child = tool("pbcopy", ours).stdin(Stdio::piped()).spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
            child.wait().unwrap();
        };
        let paste = |ours: bool| {
            let out = tool("pbpaste", ours).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        copy(false);
        assert_eq!(paste(true), text, "pasting");
        copy(true);
        assert_eq!(paste(false), text, "copying");
    }

    #[test]
    fn dragging_the_sidebar_edge_far_left_folds_it() {
        // Shown: any width, held at its narrowest, folded past half of it.
        assert_eq!(sidebar_drag_step(30, 25.0), SideDrag::Width);
        assert_eq!(sidebar_drag_step(30, 7.0), SideDrag::Width, "held at 10");
        assert_eq!(sidebar_drag_step(30, 4.9), SideDrag::Fold);
        assert_eq!(sidebar_drag_step(10, -3.0), SideDrag::Fold);
        // Folded: the window edge pulls it out past half its narrowest.
        assert_eq!(sidebar_drag_step(0, 0.5), SideDrag::Stay);
        assert_eq!(sidebar_drag_step(0, 4.0), SideDrag::Stay);
        assert_eq!(sidebar_drag_step(0, 6.0), SideDrag::Width);
    }

    #[test]
    fn theme_backgrounds_pick_the_window_appearance() {
        assert!(is_dark(0x000000) && !is_dark(0xffffff));
        for (name, dark) in [
            ("ringmaster", true),
            ("ringmaster-light", false),
            ("catppuccin-latte", false),
            ("solarized-light", false),
            ("gruvbox-dark", true),
        ] {
            let t = config::Theme::builtin(name).unwrap();
            assert_eq!(is_dark(t.background), dark, "{name}");
        }
    }
}
