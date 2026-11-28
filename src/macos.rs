//! Small AppKit helpers winit doesn't offer: native window tabs (each Silk
//! tab is an NSWindow in one tab group, like Ghostty on macOS).

use objc2::rc::Retained;
use objc2_app_kit::{NSView, NSWindow, NSWindowOrderingMode};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// The NSWindow behind a winit window.
pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return None;
    };
    // SAFETY: winit hands out a valid NSView pointer for a live window, and
    // we only use it on the main thread (the event loop thread).
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    view.window()
}

/// Stable identity of an NSWindow, to map AppKit windows back to ours.
pub fn ns_id(window: &Window) -> usize {
    ns_window(window).map_or(0, |w| Retained::as_ptr(&w) as usize)
}

/// Puts `tab` into `host`'s tab group, right after the selected tab.
pub fn add_tab(host: &Window, tab: &Window) {
    if let (Some(h), Some(t)) = (ns_window(host), ns_window(tab)) {
        h.addTabbedWindow_ordered(&t, NSWindowOrderingMode::Above);
        t.makeKeyAndOrderFront(None);
    }
}

/// All windows in `window`'s tab group in tab order (just itself if it
/// has no tabs), as `ns_id` values.
pub fn tab_ids(window: &Window) -> Vec<usize> {
    let Some(w) = ns_window(window) else {
        return Vec::new();
    };
    match w.tabbedWindows() {
        Some(list) => list.iter().map(|t| Retained::as_ptr(&t) as usize).collect(),
        None => vec![Retained::as_ptr(&w) as usize],
    }
}

/// Moves `window`'s tab by `delta` places (clamped).
pub fn move_tab(window: &Window, delta: isize) -> bool {
    let Some(w) = ns_window(window) else {
        return false;
    };
    let Some(group) = w.tabGroup() else {
        return false;
    };
    let tabs = group.windows();
    let n = tabs.len();
    if n < 2 {
        return false;
    }
    let me = Retained::as_ptr(&w);
    let Some(from) = tabs.iter().position(|t| Retained::as_ptr(&t) == me) else {
        return false;
    };
    let to = (from as isize + delta).clamp(0, n as isize - 1) as usize;
    if to == from {
        return false;
    }
    group.removeWindow(&w);
    group.insertWindow_atIndex(&w, to as isize);
    group.setSelectedWindow(Some(&w));
    w.makeKeyAndOrderFront(None);
    true
}

pub fn toggle_tab_overview(window: &Window) {
    if let Some(w) = ns_window(window) {
        w.toggleTabOverview(None);
    }
}

/// Detaches the tab into its own window.
pub fn move_tab_to_new_window(window: &Window) -> bool {
    match ns_window(window) {
        Some(w) if w.tabbedWindows().is_some_and(|t| t.len() > 1) => {
            w.moveTabToNewWindow(None);
            true
        }
        _ => false,
    }
}

/// Native window zoom (the green button), like Ghostty's toggle_maximize.
pub fn toggle_zoom(window: &Window) {
    if let Some(w) = ns_window(window) {
        w.zoom(None);
    }
}

/// Hides Silk, or shows it again if it's hidden (Ghostty's toggle_visibility).
pub fn toggle_app_hidden() {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    if app.isHidden() {
        app.unhide(None);
        app.activate();
    } else {
        app.hide(None);
    }
}
