//! Native macOS menus: the menu bar (Ringmaster / File / Edit / View / Window /
//! Help) and the right-click menu of a pane. Items run the same Actions as
//! keybinds, and their shortcuts are read from the current keybinds, so a
//! rebound key shows up in the menu too.

use std::collections::HashMap;

#[cfg(not(target_os = "macos"))]
use crate::muda;
#[cfg(target_os = "macos")]
use muda::ContextMenu;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{
    AboutMetadata, CheckMenuItem, IsMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};

use crate::engine::action::{Action, CloseTabMode, SplitTarget, TabTarget};
use crate::engine::keybind::{KeyName, Keybinds, Trigger, mods};
use crate::engine::layout::Direction;
use crate::importer::Source;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileOp {
    OpenWorkspace,
    Markdown,
    Open,
    Terminal,
    Reveal,
    Copy,
    Relative,
    Rename,
    Trash,
    Stage,
    Unstage,
    Find,
    SearchText,
    FileAction(crate::chrome::FilesAction),
    Review(crate::gitreview::Review),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileTarget {
    pub line: Option<usize>,
    pub window: winit::window::WindowId,
    pub space: crate::workspace::SpaceId,
    pub kind: crate::panels::Kind,
    pub root: std::path::PathBuf,
    pub path: std::path::PathBuf,
}

pub fn file_menu(
    keybinds: &Keybinds,
    target: FileTarget,
    dir: bool,
    git: bool,
    apps: &[String],
) -> (Menu, HashMap<MenuId, Command>) {
    use FileOp::*;
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 9000,
    };
    let mut actions = vec![
        (if dir { "Open Folder" } else { "Open File" }, Open),
        ("Open Terminal Here", Terminal),
    ];
    if !dir
        && target
            .path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
    {
        actions.push(("Preview Markdown", Markdown));
    }
    if dir {
        actions.extend([
            ("Open as Workspace", OpenWorkspace),
            ("Find in Folder…", Find),
            ("Search Text in Folder…", SearchText),
            (
                "New File Here…",
                FileAction(crate::chrome::FilesAction::ChildFile),
            ),
            (
                "New Folder Here…",
                FileAction(crate::chrome::FilesAction::ChildFolder),
            ),
        ]);
    }
    actions.extend([
        (
            if cfg!(target_os = "macos") {
                "Reveal in Finder"
            } else {
                "Open Containing Folder"
            },
            Reveal,
        ),
        ("Copy Path", Copy),
        ("Copy Relative Path", Relative),
    ]);
    if target.kind == crate::panels::Kind::Files {
        use crate::chrome::FilesAction as F;
        actions.extend([
            ("Rename…", Rename),
            ("Duplicate", FileAction(F::Duplicate)),
            ("Copy To…", FileAction(F::CopyTo)),
            ("Move To…", FileAction(F::MoveTo)),
            ("Move to Trash…", Trash),
        ]);
    }
    if git && !dir {
        use crate::gitreview::Review as R;
        actions.extend([
            ("Stage File", Stage),
            ("Unstage File", Unstage),
            ("Review Changes", Review(R::File)),
            ("Staged Diff", Review(R::FileStaged)),
            ("Unstaged Diff", Review(R::FileUnstaged)),
            ("File History", Review(R::FileHistory)),
            ("Blame", Review(R::Blame)),
        ]);
    }
    let at = actions.iter().position(|(_, op)| *op == Reveal);
    let entries: Vec<_> = actions
        .into_iter()
        .map(|(label, op)| b.command(label, Command::File(target.clone(), op)))
        .collect();
    let mut items: Vec<_> = entries
        .iter()
        .map(|entry| entry as &dyn IsMenuItem)
        .collect();
    let apps: Vec<_> = apps
        .iter()
        .map(|a| b.command(a, Command::OpenIn(a.clone(), target.path.clone())))
        .collect();
    let apps: Vec<_> = apps.iter().map(|a| a as &dyn IsMenuItem).collect();
    let open_in = submenu("Open In", &apps);
    if !apps.is_empty() {
        items.insert(at.unwrap_or(0), &open_in);
    }
    (
        Menu::with_items(&items).expect("valid file menu"),
        b.commands,
    )
}

/// What to do with an image in a terminal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PictureOp {
    Copy,
    Save,
}

/// What a menu item does.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// The image with this number in this pane.
    Picture(PictureOp, u64, u32),
    File(FileTarget, FileOp),
    /// This path in the app with this name.
    OpenIn(String, std::path::PathBuf),
    Action(Action),
    /// Switch theme for this session.
    Theme(String),
    ToggleReadOnly,
    RenameTerminal,
    RenameTab,
    ToggleSecureInput,
    OpenConfigFolder,
    ShowAllOptions,
    ShowKeybinds,
    /// Write one option to config.toml (`key`, TOML value) and reload.
    Setting(String, String),
    /// Pin an agent (its key) at the top of the sidebar, or unpin it.
    Pin(String, bool),
    /// Let two agents (core terminal ids) message and steer each other, or stop it.
    Link(String, String, bool),
    /// Put a block at an edge, or floating (None).
    Dock(crate::dock::Block, Option<crate::dock::Edge>),
    /// Back to where a block starts out.
    DockReset(crate::dock::Block),
    /// A pane (by id) becomes a tab of its own / a window of its own.
    PaneToTab(u64),
    PaneToWindow(u64),
}

/// Menu bar plus handles to the items whose check marks change.
pub struct MenuBar {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    menu: Menu,
    pub commands: HashMap<MenuId, Command>,
    secure_input: CheckMenuItem,
    read_only: CheckMenuItem,
    themes: Vec<(String, CheckMenuItem)>,
}

/// State the right-click menu depends on.
pub struct ContextState {
    pub has_selection: bool,
    pub read_only: bool,
    pub panes: usize,
    pub zoomed: bool,
    /// The image under the mouse: its pane and its number there.
    pub picture: Option<(u64, u32)>,
}

/// US-layout key code for a trigger key (menus match physical keys, so the
/// shortcut also works on Russian and other layouts).
fn code_for(key: &KeyName) -> Option<Code> {
    use Code::*;
    Some(match key {
        KeyName::Char(c) => match c {
            'a'..='z' => {
                const LETTERS: [Code; 26] = [
                    KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
                    KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
                ];
                LETTERS[(*c as u8 - b'a') as usize]
            }
            '0'..='9' => {
                const DIGITS: [Code; 10] = [
                    Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
                ];
                DIGITS[(*c as u8 - b'0') as usize]
            }
            ',' => Comma,
            '.' => Period,
            '/' => Slash,
            ';' => Semicolon,
            '\'' => Quote,
            '[' => BracketLeft,
            ']' => BracketRight,
            '\\' => Backslash,
            '-' => Minus,
            '=' => Equal,
            '`' => Backquote,
            ' ' => Space,
            _ => return None,
        },
        KeyName::Named(n) => match n.as_str() {
            "enter" => Enter,
            "tab" => Tab,
            "backspace" => Backspace,
            "escape" => Escape,
            "delete" => Delete,
            "insert" => Insert,
            "home" => Home,
            "end" => End,
            "page_up" => PageUp,
            "page_down" => PageDown,
            "arrow_up" => ArrowUp,
            "arrow_down" => ArrowDown,
            "arrow_left" => ArrowLeft,
            "arrow_right" => ArrowRight,
            "f1" => F1,
            "f2" => F2,
            "f3" => F3,
            "f4" => F4,
            "f5" => F5,
            "f6" => F6,
            "f7" => F7,
            "f8" => F8,
            "f9" => F9,
            "f10" => F10,
            "f11" => F11,
            "f12" => F12,
            _ => return None,
        },
    })
}

fn accelerator(t: &Trigger) -> Option<Accelerator> {
    let code = code_for(&t.key)?;
    let mut m = Modifiers::empty();
    for (bit, flag) in [
        (mods::SHIFT, Modifiers::SHIFT),
        (mods::CTRL, Modifiers::CONTROL),
        (mods::ALT, Modifiers::ALT),
        (mods::SUPER, Modifiers::META),
    ] {
        if t.mods & bit != 0 {
            m |= flag;
        }
    }
    Some(Accelerator::new(m, code))
}

/// A trigger as macOS shows shortcuts: `⌃⌥⇧⌘K`.
/// A keybind's keys as written (`super+shift+t`, `ctrl+a>n`,
/// `global:super+grave`) in Mac symbols (`⇧⌘T`, `⌃A N`).
pub fn trigger_text_label(keys: &str) -> String {
    let (prefix, keys) = match keys.rsplit_once('/') {
        Some((table, rest)) => (format!("{table}: "), rest),
        None => (String::new(), keys),
    };
    let parts: Vec<String> = keys
        .split('>')
        .map(|k| {
            let k = k.trim_start_matches("global:").trim_start_matches("all:");
            match crate::engine::keybind::parse_trigger(k) {
                Ok(t) => trigger_label(&t),
                Err(_) => k.to_string(),
            }
        })
        .collect();
    format!("{prefix}{}", parts.join(" "))
}

pub fn trigger_label(t: &Trigger) -> String {
    let mut out = String::new();
    for (bit, sym) in [
        (mods::CTRL, '⌃'),
        (mods::ALT, '⌥'),
        (mods::SHIFT, '⇧'),
        (mods::SUPER, '⌘'),
    ] {
        if t.mods & bit != 0 {
            out.push(sym);
        }
    }
    match &t.key {
        KeyName::Char(' ') => out.push_str("Space"),
        KeyName::Char(c) => out.extend(c.to_uppercase()),
        KeyName::Named(n) => out.push_str(match n.as_str() {
            "arrow_up" => "↑",
            "arrow_down" => "↓",
            "arrow_left" => "←",
            "arrow_right" => "→",
            "enter" => "↩",
            "backspace" => "⌫",
            "tab" => "⇥",
            "escape" => "⎋",
            "page_up" => "⇞",
            "page_down" => "⇟",
            "home" => "↖",
            "end" => "↘",
            other => other,
        }),
    }
    out
}

/// The first key bound to `action` that a menu can show.
fn shortcut(keybinds: &Keybinds, action: &Action) -> Option<Accelerator> {
    keybinds.triggers_for(action).iter().find_map(accelerator)
}

/// Builds items and remembers which command each id runs.
struct Builder<'a> {
    keybinds: &'a Keybinds,
    commands: HashMap<MenuId, Command>,
    next: u32,
}

impl Builder<'_> {
    fn id(&mut self, command: Command) -> MenuId {
        self.next += 1;
        let id = MenuId::new(format!("ring.{}", self.next));
        self.commands.insert(id.clone(), command);
        id
    }

    fn action(&mut self, text: &str, action: Action) -> MenuItem {
        self.action_enabled(text, action, true)
    }

    fn action_enabled(&mut self, text: &str, action: Action, enabled: bool) -> MenuItem {
        let accel = shortcut(self.keybinds, &action);
        let id = self.id(Command::Action(action));
        MenuItem::with_id(id, text, enabled, accel)
    }

    fn command(&mut self, text: &str, command: Command) -> MenuItem {
        let id = self.id(command);
        MenuItem::with_id(id, text, true, None)
    }

    fn check(&mut self, text: &str, command: Command, checked: bool) -> CheckMenuItem {
        let id = self.id(command);
        CheckMenuItem::with_id(id, text, true, checked, None)
    }
}

fn sep() -> PredefinedMenuItem {
    PredefinedMenuItem::separator()
}

fn submenu(text: &str, items: &[&dyn IsMenuItem]) -> Submenu {
    Submenu::with_items(text, true, items).expect("menu items are valid")
}

fn split_items(b: &mut Builder) -> [MenuItem; 4] {
    [
        b.action("Split Right", Action::NewSplit(Direction::Right)),
        b.action("Split Left", Action::NewSplit(Direction::Left)),
        b.action("Split Down", Action::NewSplit(Direction::Down)),
        b.action("Split Up", Action::NewSplit(Direction::Up)),
    ]
}

impl MenuBar {
    pub fn build(keybinds: &Keybinds, themes: &[String], current_theme: &str) -> MenuBar {
        let mut b = Builder {
            keybinds,
            commands: HashMap::new(),
            next: 0,
        };

        // Ringmaster
        let about = PredefinedMenuItem::about(
            Some("About Ringmaster"),
            Some(AboutMetadata {
                name: Some("Ringmaster".into()),
                version: Some(env!("CARGO_PKG_VERSION").into()),
                comments: Some("A fast terminal for macOS".into()),
                ..Default::default()
            }),
        );
        let updates = b.action("Check for Updates…", Action::CheckForUpdates);
        let settings = b.action("Settings…", Action::Settings(String::new()));
        let reload = b.action("Reload Configuration", Action::ReloadConfig);
        let open_file = b.action("Open Config File", Action::OpenConfig);
        let folder = b.command("Open Config Folder", Command::OpenConfigFolder);
        let ghostty = b.action("From Ghostty…", Action::ImportSettings(Source::Ghostty));
        let kitty = b.action("From Kitty…", Action::ImportSettings(Source::Kitty));
        let import = submenu("Import Settings", &[&ghostty, &kitty]);
        let secure_input = b.check("Secure Keyboard Entry", Command::ToggleSecureInput, false);
        let install_cli = b.action("Install ring Command…", Action::InstallCli);
        let restart_core = b.action("Restart Core…", Action::RestartCore);
        let quit = b.action("Quit Ringmaster", Action::Quit);
        let app = submenu(
            "Ringmaster",
            &[
                &about,
                &updates,
                &sep(),
                &settings,
                &open_file,
                &reload,
                &folder,
                &import,
                &sep(),
                &install_cli,
                &restart_core,
                &secure_input,
                &sep(),
                &PredefinedMenuItem::services(None),
                &sep(),
                &PredefinedMenuItem::hide(Some("Hide Ringmaster")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &sep(),
                &quit,
            ],
        );

        // File
        let new_window = b.action("New Window", Action::NewWindow);
        let new_tab = b.action("New Tab", Action::NewTab);
        let [right, left, down, up] = split_items(&mut b);
        let close = b.action("Close", Action::CloseSurface);
        let close_tab = b.action("Close Tab", Action::CloseTab(CloseTabMode::This));
        let close_window = b.action("Close Window", Action::CloseWindow);
        let close_all = b.action("Close All Windows", Action::CloseAllWindows);
        let file = submenu(
            "File",
            &[
                &new_window,
                &new_tab,
                &sep(),
                &right,
                &left,
                &down,
                &up,
                &sep(),
                &close,
                &close_tab,
                &close_window,
                &close_all,
            ],
        );

        // Edit
        let copy = b.action("Copy", Action::CopyToClipboard);
        let paste = b.action("Paste", Action::PasteFromClipboard);
        let select_all = b.action("Select All", Action::SelectAll);
        let clear = b.action("Clear Screen", Action::ClearScreen);
        let reset = b.action("Reset Terminal", Action::Reset);
        let rename = b.command("Change Terminal Title…", Command::RenameTerminal);
        let rename_tab = b.command("Change Tab Title…", Command::RenameTab);
        let read_only = b.check("Terminal Read-only", Command::ToggleReadOnly, false);
        let edit = submenu(
            "Edit",
            &[
                &copy,
                &paste,
                &select_all,
                &sep(),
                &clear,
                &reset,
                &sep(),
                &rename,
                &rename_tab,
                &read_only,
            ],
        );

        // View
        let bigger = b.action("Bigger Text", Action::IncreaseFontSize(1.0));
        let smaller = b.action("Smaller Text", Action::DecreaseFontSize(1.0));
        let actual = b.action("Actual Size", Action::ResetFontSize);
        let top = b.action("Scroll to Top", Action::ScrollToTop);
        let bottom = b.action("Scroll to Bottom", Action::ScrollToBottom);
        let page_up = b.action("Page Up", Action::ScrollPageUp);
        let page_down = b.action("Page Down", Action::ScrollPageDown);
        let theme_items: Vec<(String, CheckMenuItem)> = themes
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    b.check(name, Command::Theme(name.clone()), name == current_theme),
                )
            })
            .collect();
        let theme_refs: Vec<&dyn IsMenuItem> = theme_items
            .iter()
            .map(|(_, i)| i as &dyn IsMenuItem)
            .collect();
        let theme_menu = submenu("Theme", &theme_refs);
        let fullscreen = b.action("Toggle Full Screen", Action::ToggleFullscreen);
        let sidebar = b.action("Show/Hide Sidebar", Action::ToggleSidebar);
        let bare = b.action("Terminal Mode", Action::ToggleTerminalMode);
        let view = submenu(
            "View",
            &[
                &bigger,
                &smaller,
                &actual,
                &sep(),
                &top,
                &bottom,
                &page_up,
                &page_down,
                &sep(),
                &theme_menu,
                &sep(),
                &sidebar,
                &bare,
                &fullscreen,
            ],
        );

        // Window
        let zoom_split = b.action("Zoom Split", Action::ToggleSplitZoom);
        let equalize = b.action("Equalize Splits", Action::EqualizeSplits);
        let goto = [
            b.action("Previous Split", Action::GotoSplit(SplitTarget::Previous)),
            b.action("Next Split", Action::GotoSplit(SplitTarget::Next)),
            b.action(
                "Split Above",
                Action::GotoSplit(SplitTarget::Dir(Direction::Up)),
            ),
            b.action(
                "Split Below",
                Action::GotoSplit(SplitTarget::Dir(Direction::Down)),
            ),
            b.action(
                "Split Left",
                Action::GotoSplit(SplitTarget::Dir(Direction::Left)),
            ),
            b.action(
                "Split Right",
                Action::GotoSplit(SplitTarget::Dir(Direction::Right)),
            ),
        ];
        let select_split = submenu(
            "Select Split",
            &[
                &goto[0],
                &goto[1],
                &sep(),
                &goto[2],
                &goto[3],
                &goto[4],
                &goto[5],
            ],
        );
        let resize = [
            b.action("Move Divider Up", Action::ResizeSplit(Direction::Up, 10)),
            b.action(
                "Move Divider Down",
                Action::ResizeSplit(Direction::Down, 10),
            ),
            b.action(
                "Move Divider Left",
                Action::ResizeSplit(Direction::Left, 10),
            ),
            b.action(
                "Move Divider Right",
                Action::ResizeSplit(Direction::Right, 10),
            ),
        ];
        let resize_split = submenu(
            "Resize Split",
            &[&resize[0], &resize[1], &resize[2], &resize[3]],
        );
        let tab_items = [
            b.action("Show Previous Tab", Action::GotoTab(TabTarget::Offset(-1))),
            b.action("Show Next Tab", Action::GotoTab(TabTarget::Offset(1))),
            b.action("Move Tab Left", Action::MoveTab(-1)),
            b.action("Move Tab Right", Action::MoveTab(1)),
            b.action("Move Tab to New Window", Action::MoveTabToNewWindow),
            b.action("Show All Tabs", Action::ToggleTabOverview),
        ];
        let space_items = [
            b.action("New Space", Action::NewSpace),
            b.action(
                "Show Previous Space",
                Action::GotoSpace(TabTarget::Offset(-1)),
            ),
            b.action("Show Next Space", Action::GotoSpace(TabTarget::Offset(1))),
            b.action("Previous Agent", Action::GotoAgent(-1)),
            b.action("Next Agent", Action::GotoAgent(1)),
        ];
        let float = b.action("Float on Top", Action::ToggleWindowFloatOnTop);
        let schedules = b.action("Schedules…", Action::Schedules);
        let extensions = b.action(
            "MCP, Skills and Plugins…",
            Action::Extensions(Default::default()),
        );
        let resources = b.action("Resources…", Action::Resources(false));
        let spending = b.action("Spending…", Action::Spending);
        let window = submenu(
            "Window",
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(Some("Zoom")),
                &float,
                &schedules,
                &extensions,
                &resources,
                &spending,
                &sep(),
                &tab_items[0],
                &tab_items[1],
                &tab_items[2],
                &tab_items[3],
                &tab_items[4],
                &tab_items[5],
                &sep(),
                &space_items[0],
                &space_items[1],
                &space_items[2],
                &space_items[3],
                &space_items[4],
                &sep(),
                &zoom_split,
                &equalize,
                &select_split,
                &resize_split,
                &sep(),
                &PredefinedMenuItem::bring_all_to_front(None),
            ],
        );

        // Help
        let options = b.command("All Config Options", Command::ShowAllOptions);
        let keys = b.command("Keyboard Shortcuts", Command::ShowKeybinds);
        let folder2 = b.command("Open Config Folder", Command::OpenConfigFolder);
        let whats_new = b.action("What's New in Ringmaster", Action::ShowWhatsNew);
        let welcome = b.action("Welcome to Ringmaster", Action::ShowWelcome);
        let help = submenu(
            "Help",
            &[&whats_new, &welcome, &sep(), &options, &keys, &folder2],
        );

        let menu = Menu::with_items(&[&app, &file, &edit, &view, &window, &help])
            .expect("menu items are valid");
        window.set_as_windows_menu_for_nsapp();
        help.set_as_help_menu_for_nsapp();
        MenuBar {
            menu,
            commands: b.commands,
            secure_input,
            read_only,
            themes: theme_items,
        }
    }

    /// Makes this the app's menu bar. Call after the app has launched.
    pub fn install(&self) {
        #[cfg(target_os = "macos")]
        self.menu.init_for_nsapp();
    }

    pub fn set_secure_input(&self, on: bool) {
        self.secure_input.set_checked(on);
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.set_checked(on);
    }

    pub fn set_theme(&self, current: &str) {
        for (name, item) in &self.themes {
            item.set_checked(name == current);
        }
    }
}

/// Right-click menu for a pane. Returns the menu and its commands.
pub fn context_menu(keybinds: &Keybinds, state: &ContextState) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 1000,
    };
    let copy = b.action_enabled("Copy", Action::CopyToClipboard, state.has_selection);
    let paste = b.action("Paste", Action::PasteFromClipboard);
    let select_all = b.action("Select All", Action::SelectAll);
    let send = if state.has_selection {
        "Send Selection to Agent…"
    } else {
        "Send Last Output to Agent…"
    };
    let send = b.action(send, Action::SendToAgent(None, None));
    let [right, left, down, up] = split_items(&mut b);
    let several = state.panes > 1;
    let zoom = b.check(
        "Zoom Split",
        Command::Action(Action::ToggleSplitZoom),
        state.zoomed,
    );
    zoom.set_enabled(several);
    let equalize = b.action_enabled("Equalize Splits", Action::EqualizeSplits, several);
    let close = b.action(
        if several { "Close Split" } else { "Close" },
        Action::CloseSurface,
    );
    let clear = b.action("Clear Screen", Action::ClearScreen);
    let reset = b.action("Reset Terminal", Action::Reset);
    let read_only = b.check(
        "Terminal Read-only",
        Command::ToggleReadOnly,
        state.read_only,
    );
    let rename = b.command("Change Terminal Title…", Command::RenameTerminal);
    let settings = b.action("Settings…", Action::Settings(String::new()));
    let picture = state.picture.map(|(pane, image)| {
        (
            b.command("Copy Image", Command::Picture(PictureOp::Copy, pane, image)),
            b.command(
                "Save Image As…",
                Command::Picture(PictureOp::Save, pane, image),
            ),
            sep(),
        )
    });
    let mut items: Vec<&dyn IsMenuItem> = Vec::new();
    if let Some((copy, save, line)) = &picture {
        items.extend([copy as &dyn IsMenuItem, save, line]);
    }
    let lines: [_; 5] = std::array::from_fn(|_| sep());
    items.extend([&copy as &dyn IsMenuItem, &paste, &select_all]);
    #[cfg(target_os = "macos")]
    let dictate = b.action("Dictate", Action::ToggleDictation);
    #[cfg(target_os = "macos")]
    items.push(&dictate);
    items.extend([
        &send as &dyn IsMenuItem,
        &lines[0],
        &right,
        &left,
        &down,
        &up,
        &lines[1],
        &zoom,
        &equalize,
        &close,
        &lines[2],
        &clear,
        &reset,
        &read_only,
        &lines[3],
        &rename,
        &lines[4],
        &settings,
    ]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
    (menu, b.commands)
}

/// What the menu of a space depends on.
#[derive(Default)]
pub struct SpaceFacts {
    /// Its folder is in a Git repository.
    pub repo: bool,
    /// It is a worktree checkout, not the main one: it can be deleted.
    pub worktree: bool,
    /// The preset it is from, and whether that opens on launch.
    pub preset: Option<(String, bool)>,
    pub muted: bool,
    pub pinned: bool,
    pub asleep: bool,
    /// Servers in its terminals.
    pub ports: Vec<u16>,
    /// Apps its folder opens in, and its pages on the web.
    pub apps: Vec<String>,
    pub links: Vec<(String, String)>,
}

/// Right-click menu of a space in the sidebar.
pub fn space_menu(keybinds: &Keybinds, space: &SpaceFacts) -> (Menu, HashMap<MenuId, Command>) {
    let (repo, worktree, muted) = (space.repo, space.worktree, space.muted);
    let preset = space.preset.as_ref().map(|(n, on)| (n.as_str(), *on));
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 2000,
    };
    let mute = {
        let id = b.id(Command::Action(Action::ToggleSpaceMute));
        muda::CheckMenuItem::with_id(id, "Mute Notifications", true, muted, None)
    };
    let rename = b.action("Rename Space…", Action::RenameSpace);
    let new_tab = b.action("New Tab", Action::NewTab);
    let new_wt = b.action_enabled("New Worktree…", Action::NewWorktree, repo);
    let from = b.action_enabled(
        "New Worktree From…",
        Action::WorkspaceFrom(String::new()),
        repo,
    );
    let open_wt = b.action_enabled("Open Worktree…", Action::OpenWorktree, repo);
    let del_wt = b.action_enabled(
        "Delete Worktree Checkout…",
        Action::DeleteWorktree,
        worktree,
    );
    let clean = b.action_enabled("Clean Up Worktrees…", Action::CleanWorktrees, repo);
    let up = b.action("Move Space Up", Action::MoveSpace(-1));
    let down = b.action("Move Space Down", Action::MoveSpace(1));
    let new_space = b.action("New Space", Action::NewSpace);
    let close = b.action("Close Space", Action::CloseSpace);
    let to_window = b.action("Move Space to Window…", Action::MoveSpacePicker);
    let sleep = ["Put Space to Sleep", "Wake Space"][usize::from(space.asleep)];
    let sleep = b.action(sleep, Action::ToggleSpaceSleep);
    let pin = ["Pin Space", "Unpin Space"][usize::from(space.pinned)];
    let pin = b.action(pin, Action::ToggleSpacePin);
    let archive = b.action("Archive Space…", Action::ArchiveSpace);
    let archived = b.action("Archived Spaces…", Action::ArchivedSpaces);
    let save = b.action(
        if preset.is_some() {
            "Update Preset…"
        } else {
            "Save as Preset…"
        },
        Action::SaveSpacePreset,
    );
    let launch = preset.map(|(name, on)| {
        let id = b.id(Command::Action(Action::TogglePresetLaunch(
            name.to_string(),
        )));
        muda::CheckMenuItem::with_id(id, "Open on Launch", true, on, None)
    });
    let delete = preset.map(|(name, _)| {
        b.action(
            &format!("Delete Preset \u{201c}{name}\u{201d}"),
            Action::DeleteSpacePreset(name.to_string()),
        )
    });
    let note = b.action("Workspace Note…", Action::WorkspaceNote);
    let status = b.action("Workspace Status…", Action::WorkspaceStatus);
    let nested = b.action("Find Nested Repositories…", Action::FindRepositories);
    let mut open: Vec<MenuItem> = space
        .ports
        .iter()
        .take(5)
        .map(|p| b.action(&format!("Open localhost:{p}"), Action::OpenPort(*p)))
        .collect();
    if cfg!(target_os = "macos") {
        for p in space.ports.iter().take(5) {
            let open_tab = Action::OpenBrowser(format!("localhost:{p}"));
            open.push(b.action(&format!("Open localhost:{p} in a Tab"), open_tab));
        }
    }
    for (name, link) in &space.links {
        open.push(b.action(&format!("Open {name}"), Action::OpenLink(link.clone())));
    }
    let apps: Vec<MenuItem> = space
        .apps
        .iter()
        .map(|a| b.action(a, Action::OpenIn(a.clone())))
        .collect();
    let apps: Vec<&dyn IsMenuItem> = apps.iter().map(|i| i as _).collect();
    let open_in = submenu("Open In", &apps);
    let s0 = sep();
    let mut items: Vec<&dyn IsMenuItem> = open.iter().map(|i| i as _).collect();
    if !apps.is_empty() {
        items.push(&open_in);
    }
    if !items.is_empty() {
        items.push(&s0);
    }
    items.extend([
        &rename as &dyn IsMenuItem,
        &new_tab,
        &note,
        &status,
        &mute,
        &nested,
        &save,
    ]);
    if let Some(l) = &launch {
        items.push(l);
    }
    if let Some(d) = &delete {
        items.push(d);
    }
    let (s1, s2) = (sep(), sep());
    items.extend([
        &s1 as &dyn IsMenuItem,
        &new_wt,
        &from,
        &open_wt,
        &del_wt,
        &clean,
        &s2,
    ]);
    let s3 = sep();
    items.extend([
        &pin as &dyn IsMenuItem,
        &up,
        &down,
        &s3,
        &new_space,
        &to_window,
        &sleep,
        &archive,
        &archived,
        &close,
    ]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of the sidebar's Tools: of one of them, or (None) of
/// their heading. `setting` is `sidebar_tools` as it is now.
pub fn tools_menu(
    keybinds: &Keybinds,
    setting: &str,
    tool: Option<&crate::tools::Tool>,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 4000,
    };
    let (label, rest) = match tool {
        Some(t) => ("Hide This Tool", crate::tools::toggle(setting, t.word)),
        None => ("Hide Tools", String::new()),
    };
    let rest = toml::Value::String(rest).to_string();
    let hide = b.command(label, Command::Setting("sidebar_tools".into(), rest));
    let settings = Action::Settings(crate::tools::SETTINGS.into());
    let customize = b.action("Customize…", settings);
    let menu = Menu::with_items(&[&hide, &sep(), &customize]).expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of an SSH machine in the sidebar.
pub fn machine_menu(keybinds: &Keybinds, target: &str) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 4000,
    };
    let add = b.action("Add SSH Machine…", Action::AddMachine);
    let remove = b.action(
        &format!("Remove {target}"),
        Action::RemoveMachine(target.to_string()),
    );
    let menu = Menu::with_items(&[&add, &sep(), &remove]).expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of a tab in the tab row.
pub fn tab_menu(keybinds: &Keybinds, tabs: usize) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 3000,
    };
    let several = tabs > 1;
    let rename = b.action("Rename Tab…", Action::PromptTitle { window: true });
    let left = b.action_enabled("Move Tab Left", Action::MoveTab(-1), several);
    let right = b.action_enabled("Move Tab Right", Action::MoveTab(1), several);
    let out = b.action_enabled(
        "Move Tab to New Window",
        Action::MoveTabToNewWindow,
        several,
    );
    let to_space = b.action("Move Tab to Space…", Action::MoveToSpace(None));
    let to_new_space = b.action("Move Tab to New Space", Action::MoveToNewSpace(None));
    let close = b.action("Close Tab", Action::CloseTab(CloseTabMode::This));
    let others = b.action_enabled(
        "Close Other Tabs",
        Action::CloseTab(CloseTabMode::Other),
        several,
    );
    let to_right = b.action_enabled(
        "Close Tabs to the Right",
        Action::CloseTab(CloseTabMode::Right),
        several,
    );
    let menu = Menu::with_items(&[
        &rename,
        &sep(),
        &left,
        &right,
        &out,
        &to_space,
        &to_new_space,
        &sep(),
        &close,
        &others,
        &to_right,
    ])
    .expect("menu items are valid");
    (menu, b.commands)
}

/// "Move to" items for a block: its edges, floating, back to the start.
fn dock_items(
    b: &mut Builder,
    block: crate::dock::Block,
    at: crate::dock::Place,
) -> Vec<CheckMenuItem> {
    use crate::dock::{Edge, Place};
    let mut items: Vec<CheckMenuItem> = block
        .edges()
        .iter()
        .map(|e| {
            let name = match e {
                Edge::Left => "Dock Left",
                Edge::Right => "Dock Right",
                Edge::Top => "Dock at Top",
                Edge::Bottom => "Dock at Bottom",
            };
            b.check(name, Command::Dock(block, Some(*e)), at == Place::Edge(*e))
        })
        .collect();
    items.push(b.check(
        "Float",
        Command::Dock(block, None),
        matches!(at, Place::Float(_)),
    ));
    items
}

/// Right-click menu of the sidebar or the Files/Changes panel (on an
/// empty part): where it sits.
pub fn block_menu(
    keybinds: &Keybinds,
    block: crate::dock::Block,
    at: crate::dock::Place,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 5000,
    };
    let docks = dock_items(&mut b, block, at);
    let reset = b.command("Reset Position", Command::DockReset(block));
    let mut items: Vec<&dyn IsMenuItem> = docks.iter().map(|i| i as &dyn IsMenuItem).collect();
    let s = sep();
    items.extend([&s as &dyn IsMenuItem, &reset]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
    (menu, b.commands)
}

/// What the usage bar shows and where it sits.
pub struct UsageState {
    /// Every agent the bar can show, in the bar's order: (setting key,
    /// name, shown).
    pub agents: Vec<(&'static str, &'static str, bool)>,
    pub five_hour: bool,
    pub week: bool,
    pub resets: bool,
    pub meters: bool,
    pub at: crate::dock::Place,
}

/// The usage bar's menu (a click or right-click on it): which agents and
/// limits, in which order, where it sits.
pub fn usage_menu(keybinds: &Keybinds, st: &UsageState) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 6000,
    };
    let flip = |on: bool| (if on { "false" } else { "true" }).to_string();
    let set = |key: &str, value: String| Command::Setting(key.into(), value);
    let agents: Vec<muda::CheckMenuItem> = st
        .agents
        .iter()
        .map(|(key, name, on)| b.check(name, set(key, flip(*on)), *on))
        .collect();
    // Reordering is a drag in the bar itself; the menu only says so.
    let how = b.command(
        "Drag an Agent in the Bar to Move It",
        Command::Action(Action::Settings(String::new())),
    );
    how.set_enabled(false);
    let five = b.check(
        "5-Hour Limit",
        set("usage_five_hour", flip(st.five_hour)),
        st.five_hour,
    );
    let week = b.check("Weekly Limit", set("usage_week", flip(st.week)), st.week);
    let resets = b.check(
        "Reset Times",
        set("usage_resets", flip(st.resets)),
        st.resets,
    );
    let meters = b.check(
        "Meters",
        set(
            "usage_style",
            if st.meters {
                "\"text\"".into()
            } else {
                "\"bars\"".into()
            },
        ),
        st.meters,
    );
    let docks = dock_items(&mut b, crate::dock::Block::Usage, st.at);
    let history = b.action("Show History…", Action::Spending);
    let hide = b.command("Hide Usage Bar", set("usage_bar", "false".into()));
    let settings = b.action("Settings…", Action::Settings(String::new()));
    let (s1, s2, s3, s4) = (sep(), sep(), sep(), sep());
    let mut items: Vec<&dyn IsMenuItem> = agents.iter().map(|i| i as &dyn IsMenuItem).collect();
    items.extend([
        &how as &dyn IsMenuItem,
        &history,
        &s1,
        &five,
        &week,
        &resets,
        &meters,
        &s2,
    ]);
    items.extend(docks.iter().map(|i| i as &dyn IsMenuItem));
    items.extend([&s3 as &dyn IsMenuItem, &hide, &s4, &settings]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of a pane's header.
pub fn pane_menu(
    keybinds: &Keybinds,
    pane: u64,
    floating: bool,
    state: &ContextState,
    tabs: usize,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 7000,
    };
    let several = state.panes > 1;
    let [right, left, down, up] = split_items(&mut b);
    let float = b.action(
        if floating { "Dock Pane" } else { "Float Pane" },
        Action::ToggleFloatingPane,
    );
    let zoom = b.check(
        "Zoom Split",
        Command::Action(Action::ToggleSplitZoom),
        state.zoomed,
    );
    zoom.set_enabled(several);
    let to_tab = b.command("Move to New Tab", Command::PaneToTab(pane));
    to_tab.set_enabled(several);
    let to_window = b.command("Move to New Window", Command::PaneToWindow(pane));
    to_window.set_enabled(several || tabs > 1);
    let to_space = b.action("Move to Space…", Action::MoveToSpace(Some(pane)));
    let to_new_space = b.action("Move to New Space", Action::MoveToNewSpace(Some(pane)));
    let last_output = b.action("Copy Last Command Output", Action::CopyLastOutput);
    let send = b.action("Send to Agent…", Action::SendToAgent(None, None));
    let fork = b.action(
        "Fork Agent into New Worktree",
        Action::ForkAgent(Some(pane)),
    );
    let hand_off = b.action(
        "Hand Off to Another Agent…",
        Action::HandOff(Some(pane), None),
    );
    let view = b.action("Switch Between Chat and Terminal", Action::ToggleChat);
    let rename = b.command("Change Terminal Title…", Command::RenameTerminal);
    let read_only = b.check(
        "Terminal Read-only",
        Command::ToggleReadOnly,
        state.read_only,
    );
    let close = b.action(
        if several { "Close Split" } else { "Close" },
        Action::CloseSurface,
    );
    let menu = Menu::with_items(&[
        &right,
        &left,
        &down,
        &up,
        &sep(),
        &float,
        &zoom,
        &sep(),
        &to_tab,
        &to_window,
        &to_space,
        &to_new_space,
        &sep(),
        &view,
        &fork,
        &hand_off,
        &sep(),
        &last_output,
        &send,
        &rename,
        &read_only,
        &sep(),
        &close,
    ])
    .expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of an agent in the sidebar.
/// `others`: the other agents it could be linked with (key, label,
/// linked now); a Link With submenu toggles them.
pub fn agent_menu(
    keybinds: &Keybinds,
    key: &str,
    pinned: bool,
    others: &[(String, String, bool)],
    helpers: bool,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 8000,
    };
    let its = b.action("Helpers…", Action::Helpers(Some(key.to_string())));
    let pin = b.command(
        if pinned { "Unpin" } else { "Pin to Top" },
        Command::Pin(key.to_string(), !pinned),
    );
    let items: Vec<CheckMenuItem> = others
        .iter()
        .map(|(other, label, linked)| {
            b.check(
                label,
                Command::Link(key.to_string(), other.clone(), !linked),
                *linked,
            )
        })
        .collect();
    let refs: Vec<&dyn IsMenuItem> = items.iter().map(|i| i as &dyn IsMenuItem).collect();
    let link = submenu("Link With", &refs);
    let mut all: Vec<&dyn IsMenuItem> = vec![&pin];
    if helpers {
        all.push(&its);
    }
    if !others.is_empty() {
        all.push(&link);
    }
    let menu = Menu::with_items(&all).expect("menu items are valid");
    (menu, b.commands)
}

/// Shows `menu` at the mouse pointer over `window`. Blocks until it closes;
/// the chosen item arrives as a menu event.
#[cfg(target_os = "macos")]
pub fn show_context_menu(menu: &Menu, window: &winit::window::Window) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else {
        return;
    };
    if let RawWindowHandle::AppKit(h) = handle.as_raw() {
        // SAFETY: the NSView belongs to a live winit window.
        unsafe {
            menu.show_context_menu_for_nsview(h.ns_view.as_ptr(), None);
        }
    }
}

#[cfg(not(target_os = "macos"))]
thread_local! {
    static DRAWN: std::cell::RefCell<Option<Vec<muda::Row>>> = const { std::cell::RefCell::new(None) };
}

/// No native menus on Linux: the rows wait for `take_drawn`, and the
/// window draws them as a menu at the mouse.
#[cfg(not(target_os = "macos"))]
pub fn show_context_menu(menu: &Menu, _window: &winit::window::Window) {
    DRAWN.with(|d| *d.borrow_mut() = Some(menu.rows()));
}

/// The menu `show_context_menu` left, as drawn menu entries: each row runs
/// its item through `Action::MenuItem`.
#[cfg(not(target_os = "macos"))]
pub fn take_drawn() -> Option<Vec<crate::popup::Entry>> {
    use crate::popup::Entry;
    let rows = DRAWN.with(|d| d.borrow_mut().take())?;
    Some(
        rows.into_iter()
            .map(|r| match r.id {
                _ if r.separator && r.text.is_empty() => Entry::separator(),
                None => Entry::heading(r.text),
                Some(id) => {
                    let mark = match r.checked {
                        Some(true) => "\u{2713} ",
                        Some(false) => "\u{2003}",
                        None => "",
                    };
                    let mut e = Entry::item(format!("{mark}{}", r.text), Action::MenuItem(id.0));
                    e.enabled = r.enabled;
                    e.keys = r.accel.map(accel_text).unwrap_or_default();
                    e
                }
            })
            .collect(),
    )
}

/// "Ctrl+Shift+C" for a shortcut.
#[cfg(not(target_os = "macos"))]
fn accel_text(a: Accelerator) -> String {
    let mut s = String::new();
    for (m, name) in [
        (Modifiers::CONTROL, "Ctrl+"),
        (Modifiers::ALT, "Alt+"),
        (Modifiers::SHIFT, "Shift+"),
        (Modifiers::META, "Super+"),
    ] {
        if a.mods.contains(m) {
            s.push_str(name);
        }
    }
    let key = format!("{:?}", a.key);
    let key = key
        .strip_prefix("Key")
        .or_else(|| key.strip_prefix("Digit"))
        .unwrap_or(&key);
    s + match key {
        "Equal" => "=",
        "Minus" => "-",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Backslash" => "\\",
        "ArrowUp" => "\u{2191}",
        "ArrowDown" => "\u{2193}",
        "ArrowLeft" => "\u{2190}",
        "ArrowRight" => "\u{2192}",
        k => k,
    }
}

#[cfg(test)]
mod tests {
    #[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn shortcuts_come_from_keybinds() {
        let mut kb = Keybinds::with_defaults();
        let split = Action::NewSplit(Direction::Right);
        assert_eq!(
            shortcut(&kb, &split),
            Some(Accelerator::new(Modifiers::META, Code::KeyD))
        );
        // `super++` can't be shown in a menu; `super+=` is used instead.
        assert_eq!(
            shortcut(&kb, &Action::IncreaseFontSize(1.0)),
            Some(Accelerator::new(Modifiers::META, Code::Equal))
        );
        kb.apply("keybind = super+d=unbind\nkeybind = ctrl+alt+r=new_split:right");
        assert_eq!(
            shortcut(&kb, &split),
            Some(Accelerator::new(
                Modifiers::CONTROL | Modifiers::ALT,
                Code::KeyR
            ))
        );
        assert_eq!(shortcut(&kb, &Action::Reset), None);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sidebar_and_terminal_mode_shortcuts() {
        let kb = Keybinds::with_defaults();
        assert_eq!(
            shortcut(&kb, &Action::ToggleSidebar),
            Some(Accelerator::new(Modifiers::META, Code::Backslash))
        );
        assert_eq!(
            shortcut(&kb, &Action::ToggleTerminalMode),
            Some(Accelerator::new(
                Modifiers::META | Modifiers::SHIFT,
                Code::Backslash
            ))
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn arrows_and_shifted_keys() {
        let kb = Keybinds::with_defaults();
        assert_eq!(
            shortcut(&kb, &Action::ReloadConfig),
            Some(Accelerator::new(
                Modifiers::META | Modifiers::SHIFT,
                Code::Comma
            ))
        );
        assert_eq!(
            shortcut(&kb, &Action::ResizeSplit(Direction::Left, 10)),
            Some(Accelerator::new(
                Modifiers::META | Modifiers::CONTROL,
                Code::ArrowLeft
            ))
        );
    }
}
