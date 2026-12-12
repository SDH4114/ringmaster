//! The part of `muda` that `menu.rs` uses, without GTK: muda's Linux menus
//! need a GTK window and winit's isn't one. Items keep their text, id,
//! enabled and check state, so a right-click menu is drawn by Ringmaster
//! (`popup.rs`) from `Menu::rows`. There is no menu bar on Linux: its keys
//! are the keybinds, and its items are in the command palette.

use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MenuId(pub String);

impl MenuId {
    pub fn new(id: impl AsRef<str>) -> MenuId {
        MenuId(id.as_ref().to_string())
    }
}

pub mod accelerator {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct Modifiers(u8);

    impl Modifiers {
        pub const SHIFT: Modifiers = Modifiers(1);
        pub const CONTROL: Modifiers = Modifiers(2);
        pub const ALT: Modifiers = Modifiers(4);
        pub const META: Modifiers = Modifiers(8);

        pub fn empty() -> Modifiers {
            Modifiers(0)
        }

        pub fn contains(self, other: Modifiers) -> bool {
            self.0 & other.0 == other.0
        }
    }

    impl std::ops::BitOr for Modifiers {
        type Output = Modifiers;
        fn bitor(self, o: Modifiers) -> Modifiers {
            Modifiers(self.0 | o.0)
        }
    }

    impl std::ops::BitOrAssign for Modifiers {
        fn bitor_assign(&mut self, o: Modifiers) {
            self.0 |= o.0;
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Code {
        KeyA,
        KeyB,
        KeyC,
        KeyD,
        KeyE,
        KeyF,
        KeyG,
        KeyH,
        KeyI,
        KeyJ,
        KeyK,
        KeyL,
        KeyM,
        KeyN,
        KeyO,
        KeyP,
        KeyQ,
        KeyR,
        KeyS,
        KeyT,
        KeyU,
        KeyV,
        KeyW,
        KeyX,
        KeyY,
        KeyZ,
        Digit0,
        Digit1,
        Digit2,
        Digit3,
        Digit4,
        Digit5,
        Digit6,
        Digit7,
        Digit8,
        Digit9,
        Comma,
        Period,
        Slash,
        Semicolon,
        Quote,
        BracketLeft,
        BracketRight,
        Backslash,
        Minus,
        Equal,
        Backquote,
        Space,
        Enter,
        Tab,
        Backspace,
        Escape,
        Delete,
        Insert,
        Home,
        End,
        PageUp,
        PageDown,
        ArrowUp,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        F1,
        F2,
        F3,
        F4,
        F5,
        F6,
        F7,
        F8,
        F9,
        F10,
        F11,
        F12,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Accelerator {
        pub mods: Modifiers,
        pub key: Code,
    }

    impl Accelerator {
        pub fn new(mods: Modifiers, key: Code) -> Accelerator {
            Accelerator { mods, key }
        }
    }
}

use accelerator::Accelerator;

#[derive(Debug)]
pub struct Error;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("menu error")
    }
}

#[derive(Default)]
#[allow(dead_code)]
pub struct AboutMetadata {
    pub name: Option<String>,
    pub version: Option<String>,
    pub comments: Option<String>,
    /// muda has more fields; callers fill the rest with `..Default`.
    #[doc(hidden)]
    pub icon: Option<()>,
}

/// One item as stored: what a drawn menu needs.
#[doc(hidden)]
#[derive(Clone)]
pub enum Node {
    Item(Rc<RefCell<ItemData>>),
    Separator,
    /// A system item (Hide, Services...): nothing on Linux.
    None,
    Sub(String, Vec<Node>),
}

#[doc(hidden)]
pub struct ItemData {
    id: MenuId,
    text: String,
    enabled: bool,
    checked: Option<bool>,
    accel: Option<Accelerator>,
}

pub trait IsMenuItem {
    #[doc(hidden)]
    fn node(&self) -> Node;
}

fn item(
    id: MenuId,
    text: &str,
    enabled: bool,
    checked: Option<bool>,
    accel: Option<Accelerator>,
) -> Rc<RefCell<ItemData>> {
    Rc::new(RefCell::new(ItemData {
        id,
        text: text.to_string(),
        enabled,
        checked,
        accel,
    }))
}

pub struct MenuItem(Rc<RefCell<ItemData>>);

impl MenuItem {
    pub fn with_id(id: MenuId, text: &str, enabled: bool, accel: Option<Accelerator>) -> MenuItem {
        MenuItem(item(id, text, enabled, None, accel))
    }

    pub fn set_enabled(&self, on: bool) {
        self.0.borrow_mut().enabled = on;
    }
}

impl IsMenuItem for MenuItem {
    fn node(&self) -> Node {
        Node::Item(self.0.clone())
    }
}

pub struct CheckMenuItem(Rc<RefCell<ItemData>>);

impl CheckMenuItem {
    pub fn with_id(
        id: MenuId,
        text: &str,
        enabled: bool,
        checked: bool,
        accel: Option<Accelerator>,
    ) -> CheckMenuItem {
        CheckMenuItem(item(id, text, enabled, Some(checked), accel))
    }

    pub fn set_enabled(&self, on: bool) {
        self.0.borrow_mut().enabled = on;
    }

    pub fn set_checked(&self, on: bool) {
        self.0.borrow_mut().checked = Some(on);
    }
}

impl IsMenuItem for CheckMenuItem {
    fn node(&self) -> Node {
        Node::Item(self.0.clone())
    }
}

pub struct PredefinedMenuItem(Node);

impl PredefinedMenuItem {
    pub fn separator() -> PredefinedMenuItem {
        PredefinedMenuItem(Node::Separator)
    }
    pub fn about(_text: Option<&str>, _meta: Option<AboutMetadata>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn services(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn hide(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn hide_others(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn show_all(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn minimize(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn maximize(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
    pub fn bring_all_to_front(_text: Option<&str>) -> PredefinedMenuItem {
        PredefinedMenuItem(Node::None)
    }
}

impl IsMenuItem for PredefinedMenuItem {
    fn node(&self) -> Node {
        self.0.clone()
    }
}

pub struct Submenu(String, RefCell<Vec<Node>>);

impl Submenu {
    pub fn with_items(
        text: &str,
        _enabled: bool,
        items: &[&dyn IsMenuItem],
    ) -> Result<Submenu, Error> {
        Ok(Submenu(
            text.to_string(),
            RefCell::new(items.iter().map(|i| i.node()).collect()),
        ))
    }

    pub fn set_as_windows_menu_for_nsapp(&self) {}

    pub fn set_as_help_menu_for_nsapp(&self) {}
}

impl IsMenuItem for Submenu {
    fn node(&self) -> Node {
        Node::Sub(self.0.clone(), self.1.borrow().clone())
    }
}

/// One row of a drawn menu.
pub struct Row {
    pub id: Option<MenuId>,
    pub text: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub accel: Option<Accelerator>,
    /// A separator (or a submenu's heading when `text` is set).
    pub separator: bool,
}

pub struct Menu(RefCell<Vec<Node>>);

impl Menu {
    pub fn new() -> Menu {
        Menu(RefCell::new(Vec::new()))
    }

    pub fn with_items(items: &[&dyn IsMenuItem]) -> Result<Menu, Error> {
        Ok(Menu(RefCell::new(items.iter().map(|i| i.node()).collect())))
    }

    /// Every row, submenus flattened under a heading.
    pub fn rows(&self) -> Vec<Row> {
        fn walk(nodes: &[Node], out: &mut Vec<Row>) {
            for n in nodes {
                match n {
                    Node::Item(d) => {
                        let d = d.borrow();
                        out.push(Row {
                            id: Some(d.id.clone()),
                            text: d.text.clone(),
                            enabled: d.enabled,
                            checked: d.checked,
                            accel: d.accel,
                            separator: false,
                        });
                    }
                    Node::Separator => {
                        // No separator first or twice in a row.
                        if out
                            .last()
                            .is_some_and(|r| !(r.separator && r.text.is_empty()))
                        {
                            out.push(Row {
                                id: None,
                                text: String::new(),
                                enabled: false,
                                checked: None,
                                accel: None,
                                separator: true,
                            });
                        }
                    }
                    Node::None => {}
                    Node::Sub(text, items) => {
                        out.push(Row {
                            id: None,
                            text: text.clone(),
                            enabled: false,
                            checked: None,
                            accel: None,
                            separator: true,
                        });
                        walk(items, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0.borrow(), &mut out);
        while out.last().is_some_and(|r| r.separator) {
            out.pop();
        }
        out
    }
}

impl Default for Menu {
    fn default() -> Menu {
        Menu::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_state_changed_after_building() {
        let a = MenuItem::with_id(MenuId::new("a"), "Copy", true, None);
        let c = CheckMenuItem::with_id(MenuId::new("c"), "Zoom", true, false, None);
        let menu = Menu::with_items(&[
            &PredefinedMenuItem::separator(),
            &a,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::separator(),
            &c,
            &PredefinedMenuItem::separator(),
        ])
        .unwrap();
        c.set_checked(true);
        a.set_enabled(false);
        let rows = menu.rows();
        assert_eq!(rows.len(), 3, "one separator between, none at the ends");
        assert!(!rows[0].enabled && rows[1].separator);
        assert_eq!(rows[2].checked, Some(true));
        assert_eq!(rows[2].id, Some(MenuId::new("c")));
    }
}
