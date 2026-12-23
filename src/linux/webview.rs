//! The Linux side of `webview.rs`: pages aren't drawn here (`ring browse`
//! opens them in the system's browser), so there is never a view.

use winit::window::Window;

use crate::browser::view::{Event, Live};
use crate::engine::layout::Rect;

pub enum View {}

/// Text editing the menu's shortcuts ask of the page.
#[derive(Clone, Copy)]
pub enum Edit {
    Copy,
    #[allow(dead_code)]
    Cut,
    Paste,
    SelectAll,
}

impl View {
    pub fn new(_: &Window, _: &str, _: bool, _: impl Fn() + 'static) -> Option<View> {
        None
    }

    pub fn events(&self) -> Vec<Event> {
        match *self {}
    }

    pub fn live(&self) -> Live {
        match *self {}
    }

    pub fn load(&self, _: &str) {
        match *self {}
    }

    pub fn back(&self) {
        match *self {}
    }

    pub fn forward(&self) {
        match *self {}
    }

    pub fn reload(&self) {
        match *self {}
    }

    pub fn stop(&self) {
        match *self {}
    }

    pub fn annotate(&self, _: bool) {
        match *self {}
    }

    pub fn show(&mut self, _: &Window, _: Option<Rect>, _: &[Rect]) {
        match *self {}
    }

    pub fn took_click(&self) -> bool {
        match *self {}
    }

    pub fn has_keys(&self) -> bool {
        match *self {}
    }

    pub fn keys(
        &self,
        _: bool,
        _: &std::rc::Rc<std::collections::HashSet<crate::engine::keybind::Trigger>>,
    ) {
        match *self {}
    }

    pub fn take_keys(&self) {
        match *self {}
    }

    pub fn undo(&self, _: bool) -> bool {
        match *self {}
    }

    pub fn give_keys_back(&self, _: &Window) {
        match *self {}
    }

    pub fn edit(&self, _: Edit) {
        match *self {}
    }
}
