//! The page of a browser pane: a `WKWebView` over the pane, below its
//! toolbar. It loads http, https and the blank page only, asks for nothing
//! (camera, microphone, location are refused), downloads nothing and opens
//! no windows. Its dialogs and its file fields are sheets of the window, only
//! while the page is shown. The page can't reach Ringmaster: the only message handler
//! lives in a content world of our own script (`browser/annotate.js`).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSControlStateValueOn, NSEvent,
    NSEventModifierFlags, NSModalResponse, NSModalResponseOK, NSOpenPanel, NSView,
};
use objc2_foundation::{
    NSArray, NSError, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKMediaCaptureType, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationResponse,
    WKNavigationResponsePolicy, WKOpenPanelParameters, WKPermissionDecision, WKScriptMessage,
    WKScriptMessageHandler, WKSecurityOrigin, WKUIDelegate, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::scancode::PhysicalKeyExtScancode;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::browser::view::{self, Event, For, Live, Script};
use crate::engine::input;
use crate::engine::keybind::{Trigger, mods};
use crate::engine::layout::Rect;

const HANDLER: &str = "ringweb";
const ANNOTATE: &str = include_str!("browser/annotate.js");
/// A page asking where this computer is gets "denied".
const NO_LOCATION: &str = "if (window.Geolocation) { const no = (_, fail) => { if (fail) \
setTimeout(() => fail({ code: 1, PERMISSION_DENIED: 1, message: 'Denied' })); return 0; }; \
Object.defineProperty(Geolocation.prototype, 'getCurrentPosition', { value: no }); \
Object.defineProperty(Geolocation.prototype, 'watchPosition', { value: no }); }";

/// Text editing the menu's shortcuts ask of the page.
#[derive(Clone, Copy)]
pub enum Edit {
    Copy,
    Cut,
    Paste,
    SelectAll,
}

/// What the delegate hears, until the window takes it.
struct Heard {
    events: RefCell<Vec<Event>>,
    /// Wakes the window's event loop.
    wake: Box<dyn Fn()>,
    /// Dialogs of this page so far, and whether the person wants no more.
    dialogs: Cell<u32>,
    no_dialogs: Rc<Cell<bool>>,
}

/// A page's `alert` or `confirm` as a sheet; `done` hears the answer, always
/// and once. Nothing is asked for a page that isn't shown, or one that was
/// told to stop asking.
fn dialog(heard: &Heard, web: &WKWebView, text: &NSString, asks: bool, done: Box<dyn Fn(bool)>) {
    let mtm = MainThreadMarker::from(web);
    let window = web.window().filter(|_| !web.isHiddenOrHasHiddenAncestor());
    let Some(window) = window.filter(|_| !heard.no_dialogs.get()) else {
        return done(false);
    };
    let alert = NSAlert::new(mtm);
    // SAFETY: reading the page's address on the main thread.
    let host = unsafe { web.URL() }.and_then(|u| u.host());
    let host = host.map_or_else(|| "This page".into(), |h| h.to_string());
    alert.setMessageText(&NSString::from_str(&format!("{host} says")));
    let text: String = text.to_string().chars().take(2000).collect();
    alert.setInformativeText(&NSString::from_str(&text));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    if asks {
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    }
    heard.dialogs.set(heard.dialogs.get() + 1);
    if heard.dialogs.get() > 1 {
        alert.setShowsSuppressionButton(true);
        if let Some(b) = alert.suppressionButton() {
            b.setTitle(&NSString::from_str("No more dialogs from this page"));
        }
    }
    let (asked, quiet) = (alert.clone(), heard.no_dialogs.clone());
    let answer = RcBlock::new(move |r: NSModalResponse| {
        let stop = asked.suppressionButton();
        if stop.is_some_and(|b| b.state() == NSControlStateValueOn) {
            quiet.set(true);
        }
        done(r == NSAlertFirstButtonReturn);
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&answer));
}

impl Heard {
    fn push(&self, e: Event) {
        self.events.borrow_mut().push(e);
        (self.wake)();
    }

    fn failed(&self, error: &NSError) {
        // A load that was stopped or refused says so elsewhere (-999:
        // cancelled; 102: interrupted by our policy).
        if !matches!(error.code(), -999 | 102) {
            self.push(Event::Failed(error.localizedDescription().to_string()));
        }
    }
}

fn address_of(request: &NSURLRequest) -> String {
    request
        .URL()
        .and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; nothing implements
    // Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RingmasterWebDelegate"]
    #[ivars = Rc<Heard>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKScriptMessageHandler for Delegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn message(&self, _: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: a property read on the main thread.
            let body = unsafe { message.body() };
            let text = body.downcast_ref::<NSString>().map(|s| s.to_string());
            if let Some(said) = text.and_then(|t| Script::parse(&t)) {
                self.ivars().push(Event::Script(said));
            }
        }
    }

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn action(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: property reads on the main thread.
            let (url, main, download) = unsafe {
                let frame = action.targetFrame();
                (
                    address_of(&action.request()),
                    frame.is_none_or(|f| f.isMainFrame()),
                    action.respondsToSelector(sel!(shouldPerformDownload))
                        && action.shouldPerformDownload(),
                )
            };
            // Frames inside a page may hold text the page wrote itself.
            let ok = view::allowed(&url) || !main && url == "about:srcdoc";
            let policy = if download {
                self.ivars().push(Event::Download(url));
                WKNavigationActionPolicy::Cancel
            } else if ok {
                WKNavigationActionPolicy::Allow
            } else {
                if main {
                    let scheme = url.split(':').next().unwrap_or_default();
                    self.ivars().push(Event::Refused(view::refused(scheme)));
                }
                WKNavigationActionPolicy::Cancel
            };
            decide.call((policy,));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn response(
            &self,
            _: &WKWebView,
            response: &WKNavigationResponse,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: property reads on the main thread.
            let (shows, main, answer) = unsafe {
                (
                    response.canShowMIMEType(),
                    response.isForMainFrame(),
                    response.response(),
                )
            };
            let attached = answer
                .downcast_ref::<NSHTTPURLResponse>()
                .and_then(|r| {
                    r.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition"))
                })
                .is_some_and(|v| v.to_string().to_ascii_lowercase().starts_with("attachment"));
            if shows && !attached {
                return decide.call((WKNavigationResponsePolicy::Allow,));
            }
            if main {
                let url = answer.URL().and_then(|u| u.absoluteString());
                let url = url.map(|s| s.to_string()).unwrap_or_default();
                self.ivars().push(Event::Download(url));
            }
            decide.call((WKNavigationResponsePolicy::Cancel,));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            self.ivars().push(Event::Changed);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            // Another page may ask again.
            self.ivars().dialogs.set(0);
            self.ivars().no_dialogs.set(false);
            self.ivars().push(Event::Changed);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            self.ivars().push(Event::Loaded);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn fail(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            self.ivars().failed(error);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn fail_early(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            self.ivars().failed(error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn died(&self, _: &WKWebView) {
            self.ivars()
                .push(Event::Failed("The page stopped working: reload it".into()));
        }
    }

    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(&self, web: &WKWebView, text: &NSString, _: &WKFrameInfo, done: &DynBlock<dyn Fn()>) {
            let done = done.copy();
            dialog(self.ivars(), web, text, false, Box::new(move |_| done.call(())));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            web: &WKWebView,
            text: &NSString,
            _: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            let answer = move |yes: bool| done.call((Bool::new(yes),));
            dialog(self.ivars(), web, text, true, Box::new(answer));
        }

        /// A file field: the person picks the files.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn files(
            &self,
            web: &WKWebView,
            wants: &WKOpenPanelParameters,
            _: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let window = web.window().filter(|_| !web.isHiddenOrHasHiddenAncestor());
            let Some(window) = window else {
                return done.call((std::ptr::null_mut(),));
            };
            let panel = NSOpenPanel::openPanel(MainThreadMarker::from(self));
            // SAFETY: plain reads on the main thread.
            let (many, folders) =
                unsafe { (wants.allowsMultipleSelection(), wants.allowsDirectories()) };
            panel.setAllowsMultipleSelection(many);
            panel.setCanChooseDirectories(folders);
            panel.setCanChooseFiles(true);
            let (picked, done) = (panel.clone(), done.copy());
            let answer = RcBlock::new(move |r: NSModalResponse| {
                let urls = (r == NSModalResponseOK).then(|| picked.URLs());
                let urls = urls.as_ref().map_or(std::ptr::null(), Retained::as_ptr);
                done.call((urls.cast_mut(),));
            });
            panel.beginSheetModalForWindow_completionHandler(&window, &answer);
        }

        /// A link for a new window opens here; no window is made.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            web: &WKWebView,
            _: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: reads and a load on the main thread.
            unsafe {
                let request = action.request();
                let url = address_of(&request);
                if view::allowed(&url) {
                    web.loadRequest(&request);
                } else {
                    let scheme = url.split(':').next().unwrap_or_default();
                    self.ivars().push(Event::Refused(view::refused(scheme)));
                }
            }
            None
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn capture(
            &self,
            _: &WKWebView,
            _: &WKSecurityOrigin,
            _: &WKFrameInfo,
            _: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decide.call((WKPermissionDecision::Deny,));
        }

        #[unsafe(method(webView:requestDeviceOrientationAndMotionPermissionForOrigin:initiatedByFrame:decisionHandler:))]
        fn motion(
            &self,
            _: &WKWebView,
            _: &WKSecurityOrigin,
            _: &WKFrameInfo,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decide.call((WKPermissionDecision::Deny,));
        }
    }
);

#[derive(Default)]
struct Place {
    /// Set when a click in the page takes the keyboard.
    clicked: Cell<bool>,
    /// Whether the page may take the keyboard by itself (a field with
    /// autofocus): never from another pane or a field of Ringmaster's.
    may_take: Cell<bool>,
    /// The keys Ringmaster has something on.
    bound: RefCell<Rc<HashSet<Trigger>>>,
    /// Parts of the parent view where Ringmaster draws over the page:
    /// clicks there are its own.
    over: RefCell<Vec<NSRect>>,
}

define_class!(
    // SAFETY: the two overrides keep the superclass's signatures and call
    // it; nothing implements Drop.
    #[unsafe(super(WKWebView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RingmasterWebView"]
    #[ivars = Place]
    struct PageView;

    impl PageView {
        #[unsafe(method(hitTest:))]
        fn hit(&self, point: NSPoint) -> *mut NSView {
            let over = self.ivars().over.borrow().iter().any(|r| {
                point.x >= r.origin.x
                    && point.x < r.origin.x + r.size.width
                    && point.y >= r.origin.y
                    && point.y < r.origin.y + r.size.height
            });
            if over {
                return std::ptr::null_mut();
            }
            // SAFETY: the superclass's method with its own argument.
            unsafe { msg_send![super(self), hitTest: point] }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn first_responder(&self) -> bool {
            let now = NSApplication::sharedApplication(self.mtm()).currentEvent();
            let click = now.is_some_and(|e| {
                use objc2_app_kit::NSEventType as T;
                matches!(e.r#type(), T::LeftMouseDown | T::RightMouseDown | T::OtherMouseDown)
            });
            let may = click || self.ivars().may_take.get();
            self.ivars().clicked.set(click);
            // SAFETY: the superclass's method.
            may && unsafe { msg_send![super(self), becomeFirstResponder] }
        }

        /// Ringmaster's shortcuts work from a page too (`view::is_for`).
        /// ⌘X is in none of its menus, and WebKit leaves it to one.
        #[unsafe(method(performKeyEquivalent:))]
        fn shortcut(&self, event: &NSEvent) -> Bool {
            // SAFETY: the superclass's method with its own argument.
            let page = || unsafe { msg_send![super(self), performKeyEquivalent: event] };
            if !self.has_keys() {
                return page();
            }
            let flags = event.modifierFlags();
            let mut held = 0;
            for (flag, bit) in [
                (NSEventModifierFlags::Shift, mods::SHIFT),
                (NSEventModifierFlags::Control, mods::CTRL),
                (NSEventModifierFlags::Option, mods::ALT),
                (NSEventModifierFlags::Command, mods::SUPER),
            ] {
                if flags.contains(flag) {
                    held |= bit;
                }
            }
            let physical = PhysicalKey::from_scancode(u32::from(event.keyCode()));
            let plain = event.charactersIgnoringModifiers();
            let plain = plain.map(|s| s.to_string()).unwrap_or_default();
            let keys = input::triggers_at(physical, &plain, held);
            let bound = self.ivars().bound.borrow().clone();
            match view::is_for(&keys, &bound) {
                For::Page => page(),
                For::Window => {
                    // SAFETY: reading the superview on the main thread.
                    if let Some(window) = unsafe { self.superview() } {
                        window.keyDown(event);
                    }
                    Bool::YES
                }
                For::Anyone if held == mods::SUPER && physical == PhysicalKey::Code(KeyCode::KeyX) => {
                    self.edit(Edit::Cut);
                    Bool::YES
                }
                For::Anyone => {
                    let app = NSApplication::sharedApplication(self.mtm());
                    match app.mainMenu().is_some_and(|m| m.performKeyEquivalent(event)) {
                        true => Bool::YES,
                        false => page(),
                    }
                }
            }
        }
    }
);

impl PageView {
    fn has_keys(&self) -> bool {
        let first = self.window().and_then(|w| w.firstResponder());
        first
            .and_then(|r| r.downcast::<NSView>().ok())
            .is_some_and(|v| v.isDescendantOf(self))
    }

    fn edit(&self, what: Edit) {
        let none: Option<&AnyObject> = None;
        // SAFETY: the standard editing actions, which WKWebView implements.
        unsafe {
            let _: () = match what {
                Edit::Copy => msg_send![self, copy: none],
                Edit::Cut => msg_send![self, cut: none],
                Edit::Paste => msg_send![self, paste: none],
                Edit::SelectAll => msg_send![self, selectAll: none],
            };
        }
    }
}

pub struct View {
    view: Retained<PageView>,
    content: Retained<WKUserContentController>,
    world: Retained<WKContentWorld>,
    heard: Rc<Heard>,
    /// The delegate: the web view holds it weakly.
    _delegate: Retained<Delegate>,
}

/// winit's view of a window.
fn host(window: &Window) -> Option<&NSView> {
    let RawWindowHandle::AppKit(h) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: winit hands out a valid NSView for a live window; main thread.
    Some(unsafe { h.ns_view.cast().as_ref() })
}

impl View {
    /// A hidden view in `window` that loads `url`. `inspect`: Safari's web
    /// inspector may look at it.
    pub fn new(
        window: &Window,
        url: &str,
        inspect: bool,
        wake: impl Fn() + 'static,
    ) -> Option<View> {
        let mtm = MainThreadMarker::new()?;
        let parent = host(window)?;
        let heard = Rc::new(Heard {
            events: RefCell::new(Vec::new()),
            wake: Box::new(wake),
            dialogs: Cell::new(0),
            no_dialogs: Rc::default(),
        });
        let delegate = Delegate::alloc(mtm).set_ivars(heard.clone());
        // SAFETY: NSObject's init.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        // SAFETY: WebKit calls with documented values, on the main thread.
        let (view, content, world) = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            config
                .preferences()
                .setJavaScriptCanOpenWindowsAutomatically(false);
            let content = config.userContentController();
            let world = WKContentWorld::worldWithName(&NSString::from_str("Ringmaster"), mtm);
            content.addScriptMessageHandler_contentWorld_name(
                ProtocolObject::from_ref(&*delegate),
                &world,
                &NSString::from_str(HANDLER),
            );
            let start = WKUserScriptInjectionTime::AtDocumentStart;
            let ours = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(ANNOTATE),
                start,
                true,
                &world,
            );
            content.addUserScript(&ours);
            let location =
                WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(NO_LOCATION),
                    start,
                    false,
                    &WKContentWorld::pageWorld(mtm),
                );
            content.addUserScript(&location);
            let view = PageView::alloc(mtm).set_ivars(Place::default());
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
            let view: Retained<PageView> =
                msg_send![super(view), initWithFrame: frame, configuration: &*config];
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            // macOS 13.3+.
            if view.respondsToSelector(sel!(setInspectable:)) {
                view.setInspectable(inspect);
            }
            (view, content, world)
        };
        view.setHidden(true);
        parent.addSubview(&view);
        // Above the terminals' layer (z -1), below the glass bars (z 5).
        view.setWantsLayer(true);
        // SAFETY: the layer of a layer-backed view; CALayer's setter.
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![&*view, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setZPosition: 1.0f64];
            }
        }
        let made = View {
            view,
            content,
            world,
            heard,
            _delegate: delegate,
        };
        made.load(url);
        Some(made)
    }

    pub fn events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.heard.events.borrow_mut())
    }

    pub fn live(&self) -> Live {
        // SAFETY: property reads on the main thread.
        unsafe {
            Live {
                url: self
                    .view
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                title: self.view.title().map(|t| t.to_string()).unwrap_or_default(),
                loading: self.view.isLoading(),
                back: self.view.canGoBack(),
                forward: self.view.canGoForward(),
            }
        }
    }

    pub fn load(&self, url: &str) {
        if !view::allowed(url) {
            return;
        }
        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
            self.heard
                .push(Event::Failed("That address can't be read".into()));
            return;
        };
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: a load on the main thread.
        unsafe { self.view.loadRequest(&request) };
    }

    pub fn back(&self) {
        // SAFETY: a WKWebView action on the main thread.
        unsafe { self.view.goBack() };
    }

    pub fn forward(&self) {
        // SAFETY: a WKWebView action on the main thread.
        unsafe { self.view.goForward() };
    }

    pub fn reload(&self) {
        // SAFETY: a WKWebView action on the main thread.
        unsafe { self.view.reload() };
    }

    pub fn stop(&self) {
        // SAFETY: a WKWebView action on the main thread.
        unsafe { self.view.stopLoading() };
    }

    pub fn annotate(&self, on: bool) {
        let code = format!("window.__ringmaster && window.__ringmaster.annotate({on})");
        // SAFETY: our own script in our own world, main thread.
        unsafe {
            self.view
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&code),
                    None,
                    &self.world,
                    None,
                );
        }
    }

    /// Places the page over `page` (window pixels) in `window`, or hides
    /// it. `over`: parts Ringmaster draws on top of it.
    pub fn show(&mut self, window: &Window, page: Option<Rect>, over: &[Rect]) {
        let Some(parent) = host(window) else { return };
        // A pane that moved to another window.
        // SAFETY: reading the superview on the main thread.
        let sup = unsafe { self.view.superview() };
        if sup.is_none_or(|s| !std::ptr::eq(&*s, parent)) {
            self.give_keys_back(window);
            self.view.removeFromSuperview();
            parent.addSubview(&self.view);
        }
        let scale = window.scale_factor();
        let height = parent.bounds().size.height;
        let flipped = parent.isFlipped();
        let in_points = |r: Rect| {
            let (x, y, w, h) = view::frame_in_points(r, scale, height, flipped);
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
        };
        *self.view.ivars().over.borrow_mut() = over.iter().map(|r| in_points(*r)).collect();
        let page = page.filter(|r| r.w > 0 && r.h > 0);
        // Hidden with the keyboard, it would keep it from the window.
        if page.is_none() {
            self.give_keys_back(window);
        }
        match page {
            Some(r) => {
                let frame = in_points(r);
                if self.view.frame() != frame {
                    self.view.setFrame(frame);
                }
                if self.view.isHidden() {
                    self.view.setHidden(false);
                }
            }
            None => {
                if !self.view.isHidden() {
                    self.view.setHidden(true);
                }
            }
        }
    }

    /// Whether it was clicked into since the last look.
    pub fn took_click(&self) -> bool {
        self.view.ivars().clicked.take()
    }

    /// Whether keys go to the page now.
    pub fn has_keys(&self) -> bool {
        self.view.has_keys()
    }

    /// Keys go to the page again, as after a click in it.
    pub fn take_keys(&self) {
        if let Some(w) = self.view.window()
            && !self.has_keys()
        {
            w.makeFirstResponder(Some(&self.view));
        }
    }

    /// Whether the page may take the keyboard by itself now, and the keys
    /// that stay Ringmaster's.
    pub fn keys(&self, may_take: bool, bound: &Rc<HashSet<Trigger>>) {
        self.view.ivars().may_take.set(may_take);
        *self.view.ivars().bound.borrow_mut() = bound.clone();
    }

    /// Takes back (or does again) what was typed into the page; false:
    /// nothing to take back there.
    pub fn undo(&self, redo: bool) -> bool {
        let Some(m) = self.view.undoManager() else {
            return false;
        };
        match redo {
            false if m.canUndo() => m.undo(),
            true if m.canRedo() => m.redo(),
            _ => return false,
        }
        true
    }

    pub fn give_keys_back(&self, window: &Window) {
        if !self.has_keys() {
            return;
        }
        if let (Some(parent), Some(w)) = (host(window), self.view.window()) {
            w.makeFirstResponder(Some(parent));
        }
    }

    pub fn edit(&self, what: Edit) {
        self.view.edit(what);
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: WebKit calls on the main thread (panes live there).
        unsafe {
            self.content.removeScriptMessageHandlerForName_contentWorld(
                &NSString::from_str(HANDLER),
                &self.world,
            );
            self.view.stopLoading();
        }
        // The window's own view takes the keyboard back.
        // SAFETY: reading the superview on the main thread.
        let parent = unsafe { self.view.superview() };
        if self.has_keys()
            && let (Some(parent), Some(w)) = (parent, self.view.window())
        {
            w.makeFirstResponder(Some(&parent));
        }
        self.view.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::ClassType;

    /// Registering a class checks its methods against what WebKit's
    /// protocols and the superclass declare (in debug builds): a wrong one
    /// would otherwise panic when the first page opens.
    #[test]
    fn the_classes_fit_webkit() {
        assert_eq!(Delegate::class().name(), c"RingmasterWebDelegate");
        assert_eq!(PageView::class().name(), c"RingmasterWebView");
    }
}
