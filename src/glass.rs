//! Liquid Glass (macOS 26+): `NSGlassEffectView`s placed in a window's
//! view between Silk's two Metal layers. The bottom layer (terminals) is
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

/// The glass view class, once registered (None: no Liquid Glass here).
fn class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<usize>> = OnceLock::new();
    let addr = CLASS.get_or_init(|| {
        let superclass = AnyClass::get(c"NSGlassEffectView")?;
        // A view that never takes the mouse: clicks fall through to the
        // window's own view under it.
        unsafe extern "C-unwind" fn hit_test(
            _this: &AnyObject,
            _cmd: Sel,
            _point: CGPoint,
        ) -> *mut AnyObject {
            std::ptr::null_mut()
        }
        let mut builder = ClassBuilder::new(c"SilkGlassView", superclass)?;
        // SAFETY: the function matches `-(NSView *)hitTest:(NSPoint)`.
        unsafe {
            builder.add_method(
                sel!(hitTest:),
                hit_test as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
        }
        Some(builder.register() as *const AnyClass as usize)
    });
    // SAFETY: a registered class lives as long as the process.
    addr.map(|a| unsafe { &*(a as *const AnyClass) })
}

/// Whether this Mac has Liquid Glass (and `SILK_GLASS=0` doesn't turn it
/// off).
pub fn available() -> bool {
    std::env::var("SILK_GLASS").map_or(true, |v| v != "0") && class().is_some()
}

/// A window's glass panels: views made once and reused, hidden when not
/// needed.
#[derive(Default)]
pub struct Panels {
    views: Vec<Retained<AnyObject>>,
    shown: Vec<Glass>,
    tint: Option<u32>,
}

impl Panels {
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
        while self.views.len() < panels.len() {
            // SAFETY: a plain NSView subclass; +new returns a retained one.
            let v: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
            let Some(v) = v else { return };
            // SAFETY: both are NSViews; we're on the main thread.
            unsafe {
                let _: () = msg_send![view, addSubview: &*v];
            }
            self.views.push(v);
        }
        let s = scale.max(1.0);
        for (i, v) in self.views.iter().enumerate() {
            // SAFETY: NSView/NSGlassEffectView setters on the main thread.
            unsafe {
                match panels.get(i) {
                    Some(g) => {
                        let frame = CGRect::new(
                            CGPoint::new(g.x as f64 / s, g.y as f64 / s),
                            CGSize::new(g.w as f64 / s, g.h as f64 / s),
                        );
                        let _: () = msg_send![&**v, setFrame: frame];
                        let _: () = msg_send![&**v, setCornerRadius: g.radius as f64 / s];
                        let _: () = msg_send![&**v, setHidden: false];
                        let _: () = msg_send![&**v, setTintColor: color.as_deref()];
                        // Between Silk's Metal layers: bars at 5 (under
                        // their content at 10), floating panels at 20
                        // (over that, under their content at 30).
                        let layer: Option<Retained<AnyObject>> = msg_send![&**v, layer];
                        if let Some(layer) = layer {
                            let z: f64 = if g.level >= 2 { 20.0 } else { 5.0 };
                            let _: () = msg_send![&*layer, setZPosition: z];
                        }
                    }
                    None => {
                        let _: () = msg_send![&**v, setHidden: true];
                    }
                }
            }
        }
        self.shown = panels.to_vec();
    }
}
