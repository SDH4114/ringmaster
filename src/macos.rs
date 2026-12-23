//! Small AppKit helpers winit doesn't offer: native window tabs (each Ringmaster
//! tab is an NSWindow in one tab group, like Ghostty on macOS).

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSView, NSWindow};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// While it lives the computer doesn't fall asleep by itself. The screen
/// may still turn off, and a closed lid still puts it to sleep.
pub struct Awake(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl Awake {
    /// `why` is what `pmset -g assertions` shows.
    pub fn hold(why: &str) -> Option<Awake> {
        let what = NSActivityOptions::Background | NSActivityOptions::IdleSystemSleepDisabled;
        let info = NSProcessInfo::processInfo();
        let why = NSString::from_str(why);
        Some(Awake(info.beginActivityWithOptions_reason(what, &why)))
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the activity `hold` began, ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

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

/// AppKit's window number (what `window_number_at` answers).
pub fn window_number(window: &Window) -> isize {
    ns_window(window).map_or(0, |w| w.windowNumber())
}

/// The number of the frontmost window (of any app) at a screen point given
/// like winit's positions: logical points, origin at the top left of the
/// main screen. 0 = none.
pub fn window_number_at(x: f64, y: f64) -> isize {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_core_foundation::{CGPoint as NSPoint, CGRect as NSRect};
    // Cocoa's screen coordinates start at the main screen's bottom left.
    // SAFETY: NSScreen's documented class method and properties.
    let main_h = unsafe {
        let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
        if screens.is_null() {
            return 0;
        }
        let count: usize = msg_send![screens, count];
        if count == 0 {
            return 0;
        }
        let first: *mut AnyObject = msg_send![screens, objectAtIndex: 0usize];
        let frame: NSRect = msg_send![first, frame];
        frame.size.height
    };
    let point = NSPoint::new(x, main_h - y);
    // SAFETY: a class method taking a point and 0 (exclude nothing).
    unsafe {
        msg_send![class!(NSWindow), windowNumberAtPoint: point, belowWindowWithWindowNumber: 0isize]
    }
}

/// Ringmaster draws its own tabs: AppKit must not group its windows into
/// native tabs (or offer "Show Tab Bar").
pub fn disallow_native_tabs(window: &Window) {
    if let Some(w) = ns_window(window) {
        w.setTabbingMode(objc2_app_kit::NSWindowTabbingMode::Disallowed);
    }
}

/// The number on Ringmaster's Dock icon (agents that need you); None clears it.
pub fn set_dock_badge(label: Option<&str>) {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let tile = app.dockTile();
    let label = label.map(objc2_foundation::NSString::from_str);
    tile.setBadgeLabel(label.as_deref());
}

/// Native window zoom (the green button), like Ghostty's toggle_maximize.
pub fn toggle_zoom(window: &Window) {
    if let Some(w) = ns_window(window) {
        w.zoom(None);
    }
}

/// Hides Ringmaster, or shows it again if it's hidden (Ghostty's toggle_visibility).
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

/// Brings Ringmaster to the front (the quick terminal is shown from anywhere).
pub fn activate_app() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSApplication::sharedApplication(mtm).activate();
    }
}

/// System-wide hotkeys for `global:` keybinds (Carbon RegisterEventHotKey:
/// works while Ringmaster is in the background and needs no Accessibility
/// permission, unlike an event tap).
pub mod hotkeys {
    use std::ffi::c_void;
    use std::sync::Mutex;

    use crate::engine::keybind::{KeyName, Trigger, mods};

    #[repr(C)]
    struct EventTypeSpec {
        class: u32,
        kind: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct EventHotKeyId {
        signature: u32,
        id: u32,
    }

    type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> *mut c_void;
        fn InstallEventHandler(
            target: *mut c_void,
            handler: Handler,
            count: u32,
            types: *const EventTypeSpec,
            user_data: *mut c_void,
            out: *mut *mut c_void,
        ) -> i32;
        fn RegisterEventHotKey(
            key_code: u32,
            modifiers: u32,
            id: EventHotKeyId,
            target: *mut c_void,
            options: u32,
            out: *mut *mut c_void,
        ) -> i32;
        fn UnregisterEventHotKey(hotkey: *mut c_void) -> i32;
        fn GetEventParameter(
            event: *mut c_void,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            size: usize,
            actual_size: *mut usize,
            data: *mut c_void,
        ) -> i32;
    }

    const KEYBOARD_CLASS: u32 = u32::from_be_bytes(*b"keyb");
    const HOTKEY_PRESSED: u32 = 5;
    const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const TYPE_HOTKEY_ID: u32 = u32::from_be_bytes(*b"hkid");
    const SIGNATURE: u32 = u32::from_be_bytes(*b"ring");

    struct State {
        callback: Box<dyn Fn(u32) + Send>,
        /// Registered hotkey refs (raw pointers kept as usize for Send).
        refs: Vec<usize>,
        handler_installed: bool,
    }

    static STATE: Mutex<Option<State>> = Mutex::new(None);

    extern "C" fn on_hotkey(_: *mut c_void, event: *mut c_void, _: *mut c_void) -> i32 {
        let mut id = EventHotKeyId::default();
        // SAFETY: Carbon hands us a valid hotkey event; we read its ID.
        let err = unsafe {
            GetEventParameter(
                event,
                DIRECT_OBJECT,
                TYPE_HOTKEY_ID,
                std::ptr::null_mut(),
                size_of::<EventHotKeyId>(),
                std::ptr::null_mut(),
                (&mut id as *mut EventHotKeyId).cast(),
            )
        };
        if err == 0
            && id.signature == SIGNATURE
            && let Ok(state) = STATE.lock()
            && let Some(s) = state.as_ref()
        {
            (s.callback)(id.id);
        }
        0
    }

    /// macOS virtual key code (US layout positions) for a trigger key.
    pub fn key_code(key: &KeyName) -> Option<u32> {
        Some(match key {
            KeyName::Char(c) => match c {
                'a' => 0,
                's' => 1,
                'd' => 2,
                'f' => 3,
                'h' => 4,
                'g' => 5,
                'z' => 6,
                'x' => 7,
                'c' => 8,
                'v' => 9,
                'b' => 11,
                'q' => 12,
                'w' => 13,
                'e' => 14,
                'r' => 15,
                'y' => 16,
                't' => 17,
                '1' => 18,
                '2' => 19,
                '3' => 20,
                '4' => 21,
                '6' => 22,
                '5' => 23,
                '=' => 24,
                '9' => 25,
                '7' => 26,
                '-' => 27,
                '8' => 28,
                '0' => 29,
                ']' => 30,
                'o' => 31,
                'u' => 32,
                '[' => 33,
                'i' => 34,
                'p' => 35,
                'l' => 37,
                'j' => 38,
                '\'' => 39,
                'k' => 40,
                ';' => 41,
                '\\' => 42,
                ',' => 43,
                '/' => 44,
                'n' => 45,
                'm' => 46,
                '.' => 47,
                ' ' => 49,
                '`' => 50,
                _ => return None,
            },
            KeyName::Named(n) => match n.as_str() {
                "enter" => 36,
                "tab" => 48,
                "backspace" => 51,
                "escape" => 53,
                "delete" => 117,
                "home" => 115,
                "end" => 119,
                "page_up" => 116,
                "page_down" => 121,
                "arrow_left" => 123,
                "arrow_right" => 124,
                "arrow_down" => 125,
                "arrow_up" => 126,
                "f1" => 122,
                "f2" => 120,
                "f3" => 99,
                "f4" => 118,
                "f5" => 96,
                "f6" => 97,
                "f7" => 98,
                "f8" => 100,
                "f9" => 101,
                "f10" => 109,
                "f11" => 103,
                "f12" => 111,
                _ => return None,
            },
        })
    }

    fn carbon_mods(m: u8) -> u32 {
        let mut out = 0;
        if m & mods::SUPER != 0 {
            out |= 1 << 8;
        }
        if m & mods::SHIFT != 0 {
            out |= 1 << 9;
        }
        if m & mods::ALT != 0 {
            out |= 1 << 11;
        }
        if m & mods::CTRL != 0 {
            out |= 1 << 12;
        }
        out
    }

    /// Replaces all registered hotkeys. `callback` gets the index into
    /// `triggers` of the one pressed. Returns the triggers that failed
    /// (unknown key or taken by another app).
    pub fn register(triggers: &[Trigger], callback: impl Fn(u32) + Send + 'static) -> Vec<Trigger> {
        let Ok(mut guard) = STATE.lock() else {
            return triggers.to_vec();
        };
        let state = guard.get_or_insert_with(|| State {
            callback: Box::new(|_| {}),
            refs: Vec::new(),
            handler_installed: false,
        });
        for r in state.refs.drain(..) {
            // SAFETY: refs come from RegisterEventHotKey and are dropped once.
            unsafe {
                UnregisterEventHotKey(r as *mut c_void);
            }
        }
        state.callback = Box::new(callback);
        if !state.handler_installed && !triggers.is_empty() {
            let spec = EventTypeSpec {
                class: KEYBOARD_CLASS,
                kind: HOTKEY_PRESSED,
            };
            // SAFETY: plain Carbon call on the main thread; the handler is
            // a static function and lives forever.
            let err = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    on_hotkey,
                    1,
                    &spec,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            state.handler_installed = err == 0;
        }
        let mut failed = Vec::new();
        for (i, t) in triggers.iter().enumerate() {
            let Some(code) = key_code(&t.key) else {
                failed.push(t.clone());
                continue;
            };
            let mut out = std::ptr::null_mut();
            let id = EventHotKeyId {
                signature: SIGNATURE,
                id: i as u32,
            };
            // SAFETY: valid arguments; `out` receives the hotkey ref.
            let err = unsafe {
                RegisterEventHotKey(
                    code,
                    carbon_mods(t.mods),
                    id,
                    GetApplicationEventTarget(),
                    0,
                    &mut out,
                )
            };
            if err == 0 {
                state.refs.push(out as usize);
            } else {
                failed.push(t.clone());
            }
        }
        failed
    }
}

/// In a see-through window (`opacity` < 1) the title bar gets the theme
/// background at that opacity (like Ghostty) instead of being fully clear.
/// Only the title bar: a window background color would lie under the
/// content too and make it nearly opaque (0.9 over 0.9 = 0.99).
pub fn set_titlebar_background(window: &Window, rgb: u32, opacity: f32) {
    use objc2_app_kit::NSWindowButton;
    use objc2_core_graphics::CGColor;
    use objc2_quartz_core::CALayer;
    let Some(w) = ns_window(window) else { return };
    // The close button sits in the title bar view, inside its container.
    // SAFETY: walking up the view tree of a live window on the main thread.
    let bar = w
        .standardWindowButton(NSWindowButton::CloseButton)
        .and_then(|b| unsafe { b.superview() })
        .and_then(|v| unsafe { v.superview() });
    let Some(bar) = bar else {
        return;
    };
    bar.setWantsLayer(true);
    // SAFETY: -[NSView layer] on a layer-backed view, on the main thread.
    let layer: Option<objc2::rc::Retained<CALayer>> = unsafe { objc2::msg_send![&*bar, layer] };
    let Some(layer) = layer else { return };
    if opacity >= 1.0 {
        layer.setBackgroundColor(None);
        return;
    }
    let ch = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
    let color = CGColor::new_srgb(ch(16), ch(8), ch(0), f64::from(opacity.clamp(0.0, 1.0)));
    layer.setBackgroundColor(Some(&color));
}

/// Blurs what's behind a transparent window (`background_blur`), with the
/// same private CoreGraphics call Ghostty and other terminals use; 0 turns
/// it off.
pub fn set_blur(window: &Window, radius: u32) {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSMainConnectionID() -> i32;
        fn CGSSetWindowBackgroundBlurRadius(conn: i32, window: isize, radius: i32) -> i32;
    }
    if let Some(w) = ns_window(window) {
        // SAFETY: plain calls with a valid window number.
        unsafe {
            CGSSetWindowBackgroundBlurRadius(
                CGSMainConnectionID(),
                w.windowNumber(),
                radius as i32,
            );
        }
    }
}

pub use confirm_sheet as confirm_required;

/// A warning sheet on `window` with a default button `ok` and Cancel.
/// `on_ok` runs (on the main thread) if `ok` was chosen.
pub fn confirm_sheet(
    window: &Window,
    message: &str,
    info: &str,
    ok: &str,
    on_ok: impl Fn() + 'static,
) {
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSModalResponse};
    use objc2_foundation::NSString;
    let Some(ns) = ns_window(window) else { return };
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(info));
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.addButtonWithTitle(&NSString::from_str(ok));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        if response == NSAlertFirstButtonReturn {
            on_ok();
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&ns, Some(&handler));
}

/// Two ways to go on, the first by Enter, and Cancel; `on_pick` gets which.
pub fn confirm_choice(
    window: &Window,
    message: &str,
    info: &str,
    ways: [&str; 2],
    on_pick: impl Fn(usize) + 'static,
) {
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSModalResponse};
    use objc2_foundation::NSString;
    let Some(ns) = ns_window(window) else { return };
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(info));
    alert.setAlertStyle(NSAlertStyle::Warning);
    for button in [ways[0], ways[1], "Cancel"] {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        match response - NSAlertFirstButtonReturn {
            0 => on_pick(0),
            1 => on_pick(1),
            _ => {}
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&ns, Some(&handler));
}

/// `confirm_sheet` that also reports Cancel: `on_answer(true)` for `ok`.
pub fn confirm_answer(
    window: &Window,
    message: &str,
    info: &str,
    ok: &str,
    on_answer: impl Fn(bool) + 'static,
) {
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSModalResponse};
    use objc2_foundation::NSString;
    let Some(ns) = ns_window(window) else {
        return on_answer(false);
    };
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return on_answer(false);
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(info));
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.addButtonWithTitle(&NSString::from_str(ok));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        on_answer(response == NSAlertFirstButtonReturn);
    });
    alert.beginSheetModalForWindow_completionHandler(&ns, Some(&handler));
}

/// The system folder picker as a sheet on `window`, starting in `start`.
/// `on_pick` gets the chosen folder (not called on Cancel).
pub fn choose_folder(
    window: &Window,
    start: &std::path::Path,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    open_panel(window, start, "Folder for the new space", false, on_pick);
}

/// Like `choose_folder`, for a file.
pub fn choose_file(
    window: &Window,
    start: &std::path::Path,
    message: &str,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    open_panel(window, start, message, true, on_pick);
}

fn open_panel(
    window: &Window,
    start: &std::path::Path,
    message: &str,
    files: bool,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSString, NSURL};
    let Some(ns) = ns_window(window) else { return };
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(files);
    panel.setCanChooseDirectories(!files);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(true);
    panel.setPrompt(Some(&NSString::from_str("Choose")));
    panel.setMessage(Some(&NSString::from_str(message)));
    let url = NSURL::fileURLWithPath(&NSString::from_str(&start.to_string_lossy()));
    panel.setDirectoryURL(Some(&url));
    let picked = panel.clone();
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        if response != NSModalResponseOK {
            return;
        }
        if let Some(path) = picked.URL().and_then(|u| u.path()) {
            on_pick(std::path::PathBuf::from(path.to_string()));
        }
    });
    panel.beginSheetModalForWindow_completionHandler(&ns, &handler);
}

/// The system save panel as a sheet on `window`, for a new file `name`.
/// It asks itself before a file is replaced; `on_pick` isn't called on
/// Cancel.
pub fn choose_save(
    window: &Window,
    start: &std::path::Path,
    name: &str,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSSavePanel};
    use objc2_foundation::{NSString, NSURL};
    let Some(ns) = ns_window(window) else { return };
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let panel = NSSavePanel::savePanel(mtm);
    panel.setCanCreateDirectories(true);
    panel.setNameFieldStringValue(&NSString::from_str(name));
    let url = NSURL::fileURLWithPath(&NSString::from_str(&start.to_string_lossy()));
    panel.setDirectoryURL(Some(&url));
    let picked = panel.clone();
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        if response != NSModalResponseOK {
            return;
        }
        if let Some(path) = picked.URL().and_then(|u| u.path()) {
            on_pick(std::path::PathBuf::from(path.to_string()));
        }
    });
    panel.beginSheetModalForWindow_completionHandler(&ns, &handler);
}

/// Puts a PNG on the clipboard.
pub fn copy_picture(png: &[u8]) -> Result<(), String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSData, NSString};
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    let kind = NSString::from_str("public.png");
    if board.setData_forType(Some(&NSData::with_bytes(png)), &kind) {
        Ok(())
    } else {
        Err("the clipboard didn't take it".into())
    }
}

/// Files copied in Finder (the clipboard holds file URLs).
pub fn clipboard_files() -> Vec<std::path::PathBuf> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSString, NSURL};
    let board = NSPasteboard::generalPasteboard();
    let kind = NSString::from_str("public.file-url");
    let Some(items) = board.pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|i| i.stringForType(&kind))
        .filter_map(|u| NSURL::URLWithString(&u)?.path())
        .map(|p| std::path::PathBuf::from(p.to_string()))
        .collect()
}

/// A picture in the clipboard (a screenshot), as PNG.
pub fn clipboard_picture() -> Option<Vec<u8>> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard};
    use objc2_foundation::{NSDictionary, NSString};
    let board = NSPasteboard::generalPasteboard();
    if let Some(png) = board.dataForType(&NSString::from_str("public.png")) {
        return Some(png.to_vec());
    }
    let tiff = board.dataForType(&NSString::from_str("public.tiff"))?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // SAFETY: no properties, which every file type takes.
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

/// A system notification (UserNotifications). Works only from Ringmaster.app:
/// without a bundle the framework throws, so unbundled runs skip it.
/// Returns whether it was handed to the system.
pub fn notify(title: &str, body: &str) -> bool {
    post(&Notice {
        title,
        body,
        ..Notice::default()
    })
}

/// A notification like other apps': Ringmaster's icon and name, a title
/// (the agent), a subtitle (the project), what it asks, the agent's logo
/// as a picture, Allow / Deny buttons when it asks for a permission.
#[derive(Default)]
pub struct Notice<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub body: &'a str,
    /// What it is about (a pane): clicking reports `OPEN` with it to
    /// `on_notification`, `withdraw` takes its notifications away.
    pub target: Option<&'a str>,
    /// Allow and Deny buttons.
    pub choices: bool,
    /// Allow, Always and Deny instead (an agent's message to another agent).
    pub always: bool,
    /// A PNG shown beside the text.
    pub picture: Option<Vec<u8>>,
}

/// The notification's buttons (expand it, or hover it in Notification
/// Center); `on_notification` gets these action names.
pub const ALLOW: &str = "allow";
pub const DENY: &str = "deny";
/// Allow, and from now on without asking.
pub const ALWAYS: &str = "always";
/// Clicking the notification itself.
pub const OPEN: &str = "open";
/// Notifications with Allow / Deny.
const CHOICES_CATEGORY: &str = "ring-choices";
/// Notifications with Allow / Always / Deny.
const PEER_CATEGORY: &str = "ring-peer";

/// Whether the user lets Ringmaster notify: 0 not known yet, 1 yes, 2 no.
static ALLOWED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Asks for permission to notify (the system asks the user only once)
/// and remembers the answer.
fn ask_to_notify() {
    use objc2_foundation::NSError;
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};
    let done = block2::RcBlock::new(|ok: objc2::runtime::Bool, err: *mut NSError| {
        ALLOWED.store(
            if ok.as_bool() { 1 } else { 2 },
            std::sync::atomic::Ordering::Relaxed,
        );
        if !ok.as_bool() {
            // SAFETY: the framework passes a valid NSError or null.
            let why = unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string());
            eprintln!(
                "ring: notifications not allowed ({}); System Settings > Notifications > Ringmaster",
                why.unwrap_or_else(|| "turned off".into())
            );
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
}

/// Notification ids by target, for `withdraw`.
static SENT: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Posts `n`. False when it can't be shown (no app bundle, or the user
/// turned Ringmaster's notifications off): the caller shows its own.
pub fn post(n: &Notice) -> bool {
    use objc2_foundation::{NSArray, NSBundle, NSError, NSString, NSURL};
    use objc2_user_notifications::{
        UNMutableNotificationContent, UNNotificationAttachment, UNNotificationRequest,
        UNUserNotificationCenter,
    };
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return false;
    }
    // Asked each time: the answer comes back at once once the user
    // decided, and a change in System Settings is seen next time.
    let allowed = ALLOWED.load(Ordering::Relaxed);
    ask_to_notify();
    if allowed == 2 {
        return false;
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(n.title));
    if !n.subtitle.is_empty() {
        content.setSubtitle(&NSString::from_str(n.subtitle));
    }
    content.setBody(&NSString::from_str(n.body));
    let k = NEXT.fetch_add(1, Ordering::Relaxed);
    // The target rides in the identifier: `ring-<n>~<target>`.
    let id = match n.target {
        Some(t) => {
            // One thread per pane in Notification Center.
            content.setThreadIdentifier(&NSString::from_str(&format!("ring-{t}")));
            format!("ring-{k}~{t}")
        }
        None => format!("ring-{k}"),
    };
    if n.always {
        content.setCategoryIdentifier(&NSString::from_str(PEER_CATEGORY));
    } else if n.choices {
        content.setCategoryIdentifier(&NSString::from_str(CHOICES_CATEGORY));
    }
    if let Some(png) = &n.picture {
        // The system moves the file into its own store: one per notice.
        let dir = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("ringmaster")
            .join("notices");
        let file = dir.join(format!("{id}.png").replace('~', "-"));
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&file, png).is_ok() {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
            // SAFETY: a file URL of a PNG we just wrote; no options.
            match unsafe {
                UNNotificationAttachment::attachmentWithIdentifier_URL_options_error(
                    &NSString::from_str("logo"),
                    &url,
                    None,
                )
            } {
                Ok(a) => content.setAttachments(&NSArray::from_retained_slice(&[a])),
                Err(e) => eprintln!("ring: notification picture: {}", e.localizedDescription()),
            }
        }
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&id),
        &content,
        None,
    );
    let added = block2::RcBlock::new(|err: *mut NSError| {
        // SAFETY: the framework passes a valid NSError or null.
        if let Some(e) = unsafe { err.as_ref() } {
            eprintln!("ring: notification: {}", e.localizedDescription());
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, Some(&added));
    if let Some(t) = n.target {
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        sent.push((t.to_string(), id));
        let over = sent.len().saturating_sub(200);
        sent.drain(..over);
    }
    true
}

/// Takes `target`'s notifications out of Notification Center (what they
/// asked was answered in the terminal).
pub fn withdraw(target: &str) {
    use objc2_foundation::{NSArray, NSString};
    use objc2_user_notifications::UNUserNotificationCenter;
    let ids: Vec<String> = {
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        let ids = sent
            .iter()
            .filter(|(t, _)| t == target)
            .map(|(_, i)| i.clone())
            .collect();
        sent.retain(|(t, _)| t != target);
        ids
    };
    if ids.is_empty() {
        return;
    }
    let ids: Vec<_> = ids.iter().map(|i| NSString::from_str(i)).collect();
    UNUserNotificationCenter::currentNotificationCenter()
        .removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&ids));
}

/// The target a notification identifier carries (`ring-<n>~<target>`).
pub fn notice_target(id: &str) -> Option<&str> {
    id.strip_prefix("ring-")?.split_once('~').map(|(_, t)| t)
}

/// Gets (action, target) when a notification or one of its buttons is
/// clicked (set once).
type NoticeFn = Box<dyn Fn(&str, &str) + Send + Sync>;
static ON_NOTICE: std::sync::OnceLock<NoticeFn> = std::sync::OnceLock::new();

/// Calls `f(action, target)` when a notification made by `post` is
/// clicked (`OPEN`) or its Allow / Deny button pressed. Registers the
/// buttons, asks for permission to notify (at launch, so the first
/// notification isn't lost waiting for it) and makes winit's app delegate
/// the notification center's delegate: the methods are added to its
/// class, like `on_reopen`. Notifications then show while Ringmaster is
/// in front too. Only from Ringmaster.app.
pub fn on_notification(f: impl Fn(&str, &str) + Send + Sync + 'static) {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSArray, NSBundle, NSSet, NSString};
    use objc2_user_notifications::{
        UNNotificationAction, UNNotificationActionOptions, UNNotificationCategory,
        UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
        UNNotificationPresentationOptions, UNNotificationResponse, UNUserNotificationCenter,
    };
    if NSBundle::mainBundle().bundleIdentifier().is_none() || ON_NOTICE.set(Box::new(f)).is_err() {
        return;
    }
    unsafe extern "C-unwind" fn received(
        _this: *mut AnyObject,
        _cmd: Sel,
        _center: *mut AnyObject,
        response: *mut UNNotificationResponse,
        done: *mut block2::Block<dyn Fn()>,
    ) {
        // SAFETY: the framework passes a valid response.
        if let Some(response) = unsafe { response.as_ref() } {
            let action = response.actionIdentifier().to_string();
            let id = response.notification().request().identifier().to_string();
            // SAFETY: an immutable extern static of the framework.
            let default = unsafe { UNNotificationDefaultActionIdentifier }.to_string();
            let action = if action == default {
                OPEN
            } else {
                action.as_str()
            };
            if let (Some(t), Some(f)) = (notice_target(&id), ON_NOTICE.get())
                && [OPEN, ALLOW, ALWAYS, DENY].contains(&action)
            {
                f(action, t);
            }
        }
        // SAFETY: the completion handler the framework gave; called once.
        if let Some(done) = unsafe { done.as_ref() } {
            done.call(());
        }
    }
    /// Shown while Ringmaster is in front too, like a banner of any app.
    unsafe extern "C-unwind" fn will_present(
        _this: *mut AnyObject,
        _cmd: Sel,
        _center: *mut AnyObject,
        _notification: *mut AnyObject,
        done: *mut block2::Block<dyn Fn(UNNotificationPresentationOptions)>,
    ) {
        // SAFETY: the completion handler the framework gave; called once.
        if let Some(done) = unsafe { done.as_ref() } {
            done.call((
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,
            ));
        }
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    ask_to_notify();
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let button = |id: &str, title: &str, options: UNNotificationActionOptions| {
        UNNotificationAction::actionWithIdentifier_title_options(
            &NSString::from_str(id),
            &NSString::from_str(title),
            options,
        )
    };
    let actions = [
        button(ALLOW, "Allow", UNNotificationActionOptions::empty()),
        button(DENY, "Deny", UNNotificationActionOptions::Destructive),
    ];
    let category = |id: &str, actions: &[objc2::rc::Retained<UNNotificationAction>]| {
        UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
            &NSString::from_str(id),
            &NSArray::from_retained_slice(actions),
            &NSArray::new(),
            UNNotificationCategoryOptions::empty(),
        )
    };
    let peer = [
        button(ALLOW, "Allow", UNNotificationActionOptions::empty()),
        button(
            ALWAYS,
            "Always for These Two",
            UNNotificationActionOptions::empty(),
        ),
        button(DENY, "Deny", UNNotificationActionOptions::Destructive),
    ];
    center.setNotificationCategories(&NSSet::from_retained_slice(&[
        category(CHOICES_CATEGORY, &actions),
        category(PEER_CATEGORY, &peer),
    ]));
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else {
        return;
    };
    let object: &AnyObject = delegate.as_ref();
    let class: *const AnyClass = object.class();
    // SAFETY: the functions match their selectors' signatures and type
    // encodings (void; self, _cmd, center, response or notification,
    // block); class_addMethod leaves an existing method alone. The center
    // keeps a weak delegate: the app delegate lives as long as the app.
    unsafe {
        let imp: Imp = std::mem::transmute(
            received
                as unsafe extern "C-unwind" fn(
                    *mut AnyObject,
                    Sel,
                    *mut AnyObject,
                    *mut UNNotificationResponse,
                    *mut block2::Block<dyn Fn()>,
                ),
        );
        objc2::ffi::class_addMethod(
            class as *mut AnyClass,
            sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:),
            imp,
            c"v@:@@@?".as_ptr(),
        );
        let imp: Imp = std::mem::transmute(
            will_present
                as unsafe extern "C-unwind" fn(
                    *mut AnyObject,
                    Sel,
                    *mut AnyObject,
                    *mut AnyObject,
                    *mut block2::Block<dyn Fn(UNNotificationPresentationOptions)>,
                ),
        );
        objc2::ffi::class_addMethod(
            class as *mut AnyClass,
            sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:),
            imp,
            c"v@:@@@?".as_ptr(),
        );
        let _: () = msg_send![&*center, setDelegate: object];
    }
}

/// What to do when the Dock icon is clicked (set once).
static ON_REOPEN: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Calls `f` when the Dock icon is clicked while Ringmaster runs (AppKit's
/// `applicationShouldHandleReopen:hasVisibleWindows:`, which winit's app
/// delegate doesn't have: the method is added to its class).
pub fn on_reopen(f: impl Fn() + Send + Sync + 'static) {
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::sel;
    if ON_REOPEN.set(Box::new(f)).is_err() {
        return;
    }
    unsafe extern "C-unwind" fn reopen(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
        _visible: Bool,
    ) -> Bool {
        if let Some(f) = ON_REOPEN.get() {
            f();
        }
        Bool::YES
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else {
        return;
    };
    let object: &AnyObject = delegate.as_ref();
    let class: *const AnyClass = object.class();
    // "B" is BOOL on Apple Silicon, "c" on Intel.
    let types: &std::ffi::CStr = if cfg!(target_arch = "aarch64") {
        c"B@:@B"
    } else {
        c"c@:@c"
    };
    // SAFETY: the function matches the selector's signature and encoding;
    // class_addMethod leaves an existing method alone.
    let added = unsafe {
        let imp: Imp = std::mem::transmute(
            reopen
                as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, Bool) -> Bool,
        );
        objc2::ffi::class_addMethod(
            class as *mut AnyClass,
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            imp,
            types.as_ptr(),
        )
    };
    if !added.as_bool() {
        eprintln!("ring: the app delegate already handles reopen; Dock clicks won't reopen");
    }
}

/// The accent color the user picked in System Settings (0xRRGGBB), as
/// sRGB; None if AppKit can't say.
/// Whether Reduce Motion is on (System Settings > Accessibility >
/// Display): panels then fade in without moving.
pub fn reduce_motion() -> bool {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    let Some(ws) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    // SAFETY: NSWorkspace's shared instance and a BOOL getter (10.12+).
    unsafe {
        let shared: Option<Retained<AnyObject>> = msg_send![ws, sharedWorkspace];
        shared.is_some_and(|w| msg_send![&*w, accessibilityDisplayShouldReduceMotion])
    }
}

/// The Mac is in Dark Mode (the global `AppleInterfaceStyle`; Auto sets
/// it too). Read live: windows keep their own theme's appearance, so
/// the app's effective appearance doesn't say.
pub fn system_dark() -> bool {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    let Some(cls) = AnyClass::get(c"NSUserDefaults") else {
        return false;
    };
    // SAFETY: standardUserDefaults and stringForKey: (an NSString or nil).
    unsafe {
        let defaults: Option<Retained<AnyObject>> = msg_send![cls, standardUserDefaults];
        let Some(defaults) = defaults else {
            return false;
        };
        let key = NSString::from_str("AppleInterfaceStyle");
        let v: Option<Retained<NSString>> = msg_send![&*defaults, stringForKey: &*key];
        v.is_some_and(|s| s.to_string().eq_ignore_ascii_case("dark"))
    }
}

/// `NSEvent.doubleClickInterval` in seconds (the user's setting).
pub fn double_click_interval() -> Option<f64> {
    use objc2::msg_send;
    use objc2::runtime::AnyClass;
    let ev = AnyClass::get(c"NSEvent")?;
    // SAFETY: a class property returning NSTimeInterval (a double), 10.6+.
    Some(unsafe { msg_send![ev, doubleClickInterval] })
}

pub fn system_accent() -> Option<u32> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    let color_class = AnyClass::get(c"NSColor")?;
    let space_class = AnyClass::get(c"NSColorSpace")?;
    // SAFETY: class methods and getters of NSColor / NSColorSpace.
    unsafe {
        let accent: Option<Retained<AnyObject>> = msg_send![color_class, controlAccentColor];
        let srgb: Option<Retained<AnyObject>> = msg_send![space_class, sRGBColorSpace];
        let c: Option<Retained<AnyObject>> = msg_send![&*accent?, colorUsingColorSpace: &*srgb?];
        let c = c?;
        let r: f64 = msg_send![&*c, redComponent];
        let g: f64 = msg_send![&*c, greenComponent];
        let b: f64 = msg_send![&*c, blueComponent];
        let ch = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        Some(ch(r) << 16 | ch(g) << 8 | ch(b))
    }
}

/// `pbcopy` (paste = false) or `pbpaste` in UTF-8: they pick the encoding
/// from the locale, and Ringmaster.app started from the Dock or Finder has
/// none, so anything outside ASCII came out as `?`.
pub fn clipboard_command(paste: bool) -> Option<std::process::Command> {
    let mut c = std::process::Command::new(if paste {
        "/usr/bin/pbpaste"
    } else {
        "/usr/bin/pbcopy"
    });
    c.env("LC_ALL", "en_US.UTF-8");
    Some(c)
}

/// Opens files and links with their default app (`open`).
pub fn open_command() -> std::process::Command {
    std::process::Command::new("/usr/bin/open")
}

/// Plays a sound file without waiting for it.
pub fn sound_command() -> Option<std::process::Command> {
    Some(std::process::Command::new("/usr/bin/afplay"))
}

/// Moves `path` (a link itself, never its target) to the Trash the way
/// Finder does.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    trash_to(path).map(drop)
}

/// `trash`, returning where the item went.
fn trash_to(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let path = path.to_str().ok_or("Expected a UTF-8 path")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let mut out = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut out))
        .map_err(|e| e.localizedDescription().to_string())?;
    out.and_then(|u| u.path())
        .map(|p| std::path::PathBuf::from(p.to_string()))
        .ok_or_else(|| "The Trash did not report the new location".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_ids_carry_their_target() {
        assert_eq!(notice_target("ring-3~17"), Some("17"));
        assert_eq!(notice_target("ring-3"), None);
        assert_eq!(notice_target("other~1"), None);
    }

    #[test]
    fn trash_moves_a_link_not_its_target() {
        let dir = std::env::temp_dir().join(format!("ring-trash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target ü.txt");
        let link = dir.join("link ü");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let trashed = trash_to(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(std::fs::symlink_metadata(&trashed).unwrap().is_symlink());
        std::fs::remove_file(&trashed).unwrap();
        assert!(trash(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
