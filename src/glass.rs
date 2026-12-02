//! Liquid Glass (macOS 26+): `NSGlassEffectView`s placed in a window's
//! view between Ringmaster's two Metal layers. The bottom layer (terminals) is
//! what the glass bends and blurs; the top layer draws what sits on it.
//! The views are a runtime subclass whose `hitTest:` answers nil, so
//! every click still reaches winit's view. Without the class (older
//! macOS) there is no glass and panels are drawn solid.

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::engine::scene::Glass;

/// A subclass of `superclass` named `name` whose `hitTest:` is nil: a view
/// that never takes the mouse, so clicks fall through to winit's view.
/// `flipped`: y grows downward (like winit's view), for views that hold
/// panels placed in Ringmaster's top-down pixels.
fn passive(
    name: &'static std::ffi::CStr,
    superclass: &std::ffi::CStr,
    flipped: bool,
) -> Option<usize> {
    let superclass = AnyClass::get(superclass)?;
    unsafe extern "C-unwind" fn hit_test(
        _this: &AnyObject,
        _cmd: Sel,
        _point: CGPoint,
    ) -> *mut AnyObject {
        std::ptr::null_mut()
    }
    unsafe extern "C-unwind" fn is_flipped(_this: &AnyObject, _cmd: Sel) -> objc2::runtime::Bool {
        objc2::runtime::Bool::YES
    }
    let mut builder = ClassBuilder::new(name, superclass)?;
    // SAFETY: the functions match `-(NSView *)hitTest:(NSPoint)` and
    // `-(BOOL)isFlipped`.
    unsafe {
        builder.add_method(
            sel!(hitTest:),
            hit_test as unsafe extern "C-unwind" fn(_, _, _) -> _,
        );
        if flipped {
            builder.add_method(
                sel!(isFlipped),
                is_flipped as unsafe extern "C-unwind" fn(_, _) -> _,
            );
        }
    }
    Some(builder.register() as *const AnyClass as usize)
}

// SAFETY: a registered class lives as long as the process.
fn class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<usize>> = OnceLock::new();
    let addr = CLASS.get_or_init(|| passive(c"RingmasterGlassView", c"NSGlassEffectView", false));
    addr.map(|a| unsafe { &*(a as *const AnyClass) })
}

/// The container that merges nearby glass (`NSGlassEffectContainerView`),
/// and the flipped plain view that holds its panels. None without it.
fn container_classes() -> Option<(&'static AnyClass, &'static AnyClass)> {
    static CLASSES: OnceLock<Option<(usize, usize)>> = OnceLock::new();
    let addrs = CLASSES.get_or_init(|| {
        let container = passive(
            c"RingmasterGlassContainer",
            c"NSGlassEffectContainerView",
            false,
        )?;
        let content = passive(c"RingmasterGlassContent", c"NSView", true)?;
        Some((container, content))
    });
    // SAFETY: registered classes live as long as the process.
    addrs.map(|(a, b)| unsafe { (&*(a as *const AnyClass), &*(b as *const AnyClass)) })
}

/// How close (points) two glass panels may be before the container joins
/// them into one shape: the gaps between bars (6 pt) stay, panels that
/// touch melt together like Apple's toolbars.
const MERGE_SPACING: f64 = 4.0;

/// Whether this Mac has Liquid Glass (and `RING_GLASS=0` doesn't turn it
/// off).
pub fn available() -> bool {
    std::env::var("RING_GLASS").map_or(true, |v| v != "0") && class().is_some()
}

/// A window's glass panels: views made once and reused, hidden when not
/// needed.
#[derive(Default)]
pub struct Panels {
    /// The blur behind the whole window: a clear glass view. With glass in
    /// the window, CoreGraphics' own background blur turns black.
    backdrop: Option<Retained<AnyObject>>,
    /// Glass views by level (0: bars, 1: floating panels).
    views: [Vec<Retained<AnyObject>>; 2],
    /// Per level: where its glass views go (a container's flipped content
    /// view; winit's view itself without containers).
    hosts: [Option<Retained<AnyObject>>; 2],
    shown: Vec<Glass>,
    tint: Option<u32>,
}

impl Panels {
    /// The blur behind the window (main thread): `strength` 0 = none, 1 =
    /// the clear glass's full blur; in between the glass fades, so the
    /// sharp desktop shows through it (the glass has no radius to set). It
    /// sits behind `view` (winit's), the size of it.
    pub fn set_backdrop(&mut self, view: &AnyObject, strength: f64) {
        let on = strength > 0.0;
        if on && self.backdrop.is_none() {
            let Some(class) = class() else { return };
            // SAFETY: NSView/NSGlassEffectView calls with documented
            // values; main thread.
            unsafe {
                let v: Option<Retained<AnyObject>> = msg_send![class, new];
                let Some(v) = v else { return };
                // Behind winit's view, in its superview: inside it, AppKit
                // draws it over the Metal layers whatever their z.
                let sup: Option<Retained<AnyObject>> = msg_send![view, superview];
                let Some(sup) = sup else { return };
                let frame: CGRect = msg_send![view, frame];
                let _: () = msg_send![&*v, setFrame: frame];
                // Width and height follow the window (NSViewWidthSizable |
                // NSViewHeightSizable).
                let _: () = msg_send![&*v, setAutoresizingMask: 18usize];
                // Clear glass (NSGlassEffectViewStyleClear = 1): the
                // desktop shows through, softened.
                let _: () = msg_send![&*v, setStyle: 1isize];
                // NSWindowBelow = -1.
                let _: () =
                    msg_send![&*sup, addSubview: &*v, positioned: -1isize, relativeTo: view];
                self.backdrop = Some(v);
            }
        }
        if let Some(v) = &self.backdrop {
            // SAFETY: NSView setter on the main thread.
            unsafe {
                let _: () = msg_send![&**v, setHidden: !on];
                let _: () = msg_send![&**v, setAlphaValue: strength.clamp(0.0, 1.0)];
            }
        }
    }

    /// Where glass views of `level` go, made on first use: a container
    /// covering `view` at the level's depth, between Ringmaster's Metal layers
    /// (bars at 5, under their content at 10; floating panels at 20, over
    /// that and under their content at 30). Without containers (older
    /// macOS 26 builds) `view` itself, each glass view getting the depth.
    fn host(&mut self, view: &AnyObject, level: usize) -> Option<Retained<AnyObject>> {
        if let Some(h) = &self.hosts[level] {
            return Some(h.clone());
        }
        let z: f64 = if level == 1 { 20.0 } else { 5.0 };
        // SAFETY: NSView calls with documented values; main thread.
        let host = unsafe {
            match container_classes() {
                Some((container_class, content_class)) => {
                    let bounds: CGRect = msg_send![view, bounds];
                    let container: Option<Retained<AnyObject>> = msg_send![container_class, new];
                    let content: Option<Retained<AnyObject>> = msg_send![content_class, new];
                    let (container, content) = (container?, content?);
                    for v in [&container, &content] {
                        let _: () = msg_send![&**v, setFrame: bounds];
                        // Width and height follow the window.
                        let _: () = msg_send![&**v, setAutoresizingMask: 18usize];
                    }
                    let _: () = msg_send![&*container, setSpacing: MERGE_SPACING];
                    let _: () = msg_send![&*container, setContentView: &*content];
                    let _: () = msg_send![view, addSubview: &*container];
                    let _: () = msg_send![&*container, setWantsLayer: true];
                    let layer: Option<Retained<AnyObject>> = msg_send![&*container, layer];
                    let _: () = msg_send![&*layer?, setZPosition: z];
                    content
                }
                None => {
                    let v: Retained<AnyObject> =
                        Retained::retain(view as *const _ as *mut AnyObject)?;
                    v
                }
            }
        };
        self.hosts[level] = Some(host.clone());
        Some(host)
    }

    /// Shows `panels` (frame pixels at `scale` px a point) over `view`'s
    /// bottom layer, tinted toward `tint` (0xRRGGBB, the theme's panel
    /// color) so the glass matches the theme. Main thread only.
    pub fn sync(&mut self, view: &AnyObject, panels: &[Glass], scale: f64, tint: u32) {
        let retint = self.tint != Some(tint);
        if panels == self.shown.as_slice() && !retint {
            return;
        }
        self.tint = Some(tint);
        let color: Option<Retained<AnyObject>> = AnyClass::get(c"NSColor").and_then(|cls| {
            let ch = |shift: u32| ((tint >> shift) & 0xff) as f64 / 255.0;
            // SAFETY: a class method returning an autoreleased NSColor.
            unsafe {
                msg_send![cls, colorWithSRGBRed: ch(16), green: ch(8), blue: ch(0), alpha: 0.55f64]
            }
        });
        let Some(class) = class() else { return };
        let s = scale.max(1.0);
        for level in 0..2 {
            let Some(host) = self.host(view, level) else {
                return;
            };
            let mine: Vec<&Glass> = panels
                .iter()
                .filter(|g| usize::from(g.level >= 2) == level)
                .collect();
            let views = &mut self.views[level];
            while views.len() < mine.len() {
                // SAFETY: a plain NSView subclass; +new returns a retained one.
                let v: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
                let Some(v) = v else { return };
                // SAFETY: both are NSViews; we're on the main thread.
                unsafe {
                    let _: () = msg_send![&*host, addSubview: &*v];
                }
                views.push(v);
            }
            for (i, v) in views.iter().enumerate() {
                // SAFETY: NSView/NSGlassEffectView setters on the main thread.
                unsafe {
                    match mine.get(i) {
                        Some(g) => {
                            let frame = CGRect::new(
                                CGPoint::new(g.x as f64 / s, g.y as f64 / s),
                                CGSize::new(g.w as f64 / s, g.h as f64 / s),
                            );
                            let _: () = msg_send![&**v, setFrame: frame];
                            let _: () = msg_send![&**v, setCornerRadius: g.radius as f64 / s];
                            let _: () = msg_send![&**v, setHidden: false];
                            let _: () = msg_send![&**v, setAlphaValue: f64::from(g.alpha) / 255.0];
                            let _: () = msg_send![&**v, setTintColor: color.as_deref()];
                            if container_classes().is_none() {
                                // Right in winit's view: the view's own depth.
                                let layer: Option<Retained<AnyObject>> = msg_send![&**v, layer];
                                if let Some(layer) = layer {
                                    let z: f64 = if level == 1 { 20.0 } else { 5.0 };
                                    let _: () = msg_send![&*layer, setZPosition: z];
                                }
                            }
                        }
                        None => {
                            let _: () = msg_send![&**v, setHidden: true];
                        }
                    }
                }
            }
        }
        self.shown = panels.to_vec();
    }
}
