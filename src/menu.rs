//! Native macOS menus: the menu bar (Silk / File / Edit / View / Window /
//! Help) and the right-click menu of a pane. Items run the same Actions as
//! keybinds, and their shortcuts are read from the current keybinds, so a
//! rebound key shows up in the menu too.

use std::collections::HashMap;

use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{
    AboutMetadata, CheckMenuItem, ContextMenu, IsMenuItem, Menu, MenuId, MenuItem,
    PredefinedMenuItem, Submenu,
};

use crate::engine::action::{Action, CloseTabMode, SplitTarget, TabTarget};
use crate::engine::keybind::{KeyName, Keybinds, Trigger, mods};
use crate::engine::layout::Direction;

/// What a menu item does.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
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
}

/// Menu bar plus handles to the items whose check marks change.
pub struct MenuBar {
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
        let id = MenuId::new(format!("silk.{}", self.next));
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

    /// An action item with a program's logo (by `icon` name, see icons.rs).
    fn action_icon(
        &mut self,
        text: &str,
        action: Action,
        enabled: bool,
        icon: &str,
    ) -> muda::IconMenuItem {
        let accel = shortcut(self.keybinds, &action);
        let id = self.id(Command::Action(action));
        // 32 px = 16 pt on a Retina screen (like system menu icons); mono marks in gray,
        // readable in light and dark menus.
        let image = crate::icons::find(icon)
            .and_then(|i| i.rgba(32, 0x8e8e93))
            .and_then(|rgba| muda::Icon::from_rgba(rgba, 32, 32).ok());
        muda::IconMenuItem::with_id(id, text, enabled, image, accel)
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

        // Silk
        let about = PredefinedMenuItem::about(
            Some("About Silk"),
            Some(AboutMetadata {
                name: Some("Silk".into()),
                version: Some(env!("CARGO_PKG_VERSION").into()),
                comments: Some("A fast terminal for macOS".into()),
                ..Default::default()
            }),
        );
        let settings = b.action("Settings…", Action::Settings);
        let reload = b.action("Reload Configuration", Action::ReloadConfig);
        let open_file = b.action("Open Config File", Action::OpenConfig);
        let folder = b.command("Open Config Folder", Command::OpenConfigFolder);
        let secure_input = b.check("Secure Keyboard Entry", Command::ToggleSecureInput, false);
        let install_cli = b.action("Install silk Command…", Action::InstallCli);
        let restart_core = b.action("Restart Core…", Action::RestartCore);
        let quit = b.action("Quit Silk", Action::Quit);
        let app = submenu(
            "Silk",
            &[
                &about,
                &sep(),
                &settings,
                &open_file,
                &reload,
                &folder,
                &sep(),
                &install_cli,
                &restart_core,
                &secure_input,
                &sep(),
                &PredefinedMenuItem::services(None),
                &sep(),
                &PredefinedMenuItem::hide(Some("Hide Silk")),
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
        let window = submenu(
            "Window",
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(Some("Zoom")),
                &float,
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
        let help = submenu("Help", &[&options, &keys, &folder2]);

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
    let settings = b.action("Settings…", Action::Settings);
    let menu = Menu::with_items(&[
        &copy,
        &paste,
        &select_all,
        &sep(),
        &right,
        &left,
        &down,
        &up,
        &sep(),
        &zoom,
        &equalize,
        &close,
        &sep(),
        &clear,
        &reset,
        &read_only,
        &sep(),
        &rename,
        &sep(),
        &settings,
    ])
    .expect("menu items are valid");
    (menu, b.commands)
}

/// Right-click menu of a space in the sidebar. `repo`: its folder is in
/// a git repo; `worktree`: it is a worktree checkout (can be deleted).
pub fn space_menu(
    keybinds: &Keybinds,
    repo: bool,
    worktree: bool,
    preset: Option<(&str, bool)>,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 2000,
    };
    let rename = b.action("Rename Space…", Action::RenameSpace);
    let new_tab = b.action("New Tab", Action::NewTab);
    let new_wt = b.action_enabled("New Worktree…", Action::NewWorktree, repo);
    let open_wt = b.action_enabled("Open Worktree…", Action::OpenWorktree, repo);
    let del_wt = b.action_enabled(
        "Delete Worktree Checkout…",
        Action::DeleteWorktree,
        worktree,
    );
    let up = b.action("Move Space Up", Action::MoveSpace(-1));
    let down = b.action("Move Space Down", Action::MoveSpace(1));
    let new_space = b.action("New Space", Action::NewSpace);
    let close = b.action("Close Space", Action::CloseSpace);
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
    let mut items: Vec<&dyn IsMenuItem> = vec![&rename, &new_tab, &save];
    if let Some(l) = &launch {
        items.push(l);
    }
    if let Some(d) = &delete {
        items.push(d);
    }
    let (s1, s2) = (sep(), sep());
    items.extend([&s1 as &dyn IsMenuItem, &new_wt, &open_wt, &del_wt, &s2]);
    let s3 = sep();
    items.extend([&up as &dyn IsMenuItem, &down, &s3, &new_space, &close]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
    (menu, b.commands)
}

/// The "+" menu at the top right (like herdr-app's): a terminal, an
/// agent (`agents`: name, command, installed), a space or a worktree.
pub fn new_menu(
    keybinds: &Keybinds,
    agents: &[(&str, &str, bool)],
    presets: &[String],
    repo: bool,
) -> (Menu, HashMap<MenuId, Command>) {
    let mut b = Builder {
        keybinds,
        commands: HashMap::new(),
        next: 5000,
    };
    let terminal = b.action("Terminal", Action::NewTab);
    let heading = MenuItem::new("Start an agent", false, None);
    let agent_items: Vec<muda::IconMenuItem> = agents
        .iter()
        .map(|(name, cmd, ok)| {
            let text = if *ok {
                (*name).to_string()
            } else {
                format!("{name} — not installed")
            };
            b.action_icon(&text, Action::StartAgent((*cmd).to_string()), *ok, cmd)
        })
        .collect();
    let preset_items: Vec<MenuItem> = presets
        .iter()
        .map(|p| b.action(p, Action::OpenSpace(p.clone())))
        .collect();
    let preset_heading = MenuItem::new("Open a space", false, None);
    let s3 = sep();
    let space = b.action("New Space", Action::NewSpace);
    let new_wt = b.action_enabled("New Worktree…", Action::NewWorktree, repo);
    let open_wt = b.action_enabled("Open Worktree…", Action::OpenWorktree, repo);
    let (s1, s2) = (sep(), sep());
    let mut items: Vec<&dyn IsMenuItem> = vec![&terminal, &s1, &heading];
    items.extend(agent_items.iter().map(|i| i as &dyn IsMenuItem));
    items.push(&s2);
    if !preset_items.is_empty() {
        items.push(&preset_heading);
        items.extend(preset_items.iter().map(|i| i as &dyn IsMenuItem));
        items.push(&s3);
    }
    items.extend([&space as &dyn IsMenuItem, &new_wt, &open_wt]);
    let menu = Menu::with_items(&items).expect("menu items are valid");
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
        &sep(),
        &close,
        &others,
        &to_right,
    ])
    .expect("menu items are valid");
    (menu, b.commands)
}

/// Shows `menu` at the mouse pointer over `window`. Blocks until it closes;
/// the chosen item arrives as a menu event.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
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
