//! SF Symbols (the icons macOS draws its own interface with) as alpha
//! masks: AppKit makes the symbol image, CoreGraphics draws it into a
//! one-byte-a-pixel buffer, tinted later like text. None where the system
//! lacks a symbol (older macOS): callers then draw a text mark.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::NSString;

use crate::engine::scene::Mask;

/// Weights as AppKit's NSFontWeight values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

impl Weight {
    fn ns(self) -> f64 {
        match self {
            Weight::Regular => 0.0,
            Weight::Medium => 0.23,
            Weight::Semibold => 0.3,
        }
    }
}

type Key = (&'static str, usize, Weight);

thread_local! {
    static CACHE: RefCell<HashMap<Key, Option<Arc<Mask>>>> = RefCell::new(HashMap::new());
}

/// Symbol `name` ("plus", "xmark", "gearshape") fitted in a `px` square,
/// centered, cached.
/// A symbol name read at runtime (What's New), kept for good: the few
/// names there are live as long as the cache that keys on them.
pub fn intern(name: &str) -> &'static str {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let set = names.get_or_insert_with(HashSet::new);
    if let Some(n) = set.get(name) {
        return n;
    }
    let n: &'static str = Box::leak(name.to_string().into_boxed_str());
    set.insert(n);
    n
}

pub fn mask(name: &'static str, px: usize, weight: Weight) -> Option<Arc<Mask>> {
    if px == 0 {
        return None;
    }
    let key = (name, px, weight);
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let made = draw(name, px, weight).map(|(w, h, a)| Mask::new(w, h, a));
    CACHE.with(|c| c.borrow_mut().insert(key, made.clone()));
    made
}

fn draw(name: &str, px: usize, weight: Weight) -> Option<(usize, usize, Vec<u8>)> {
    let ns_image = AnyClass::get(c"NSImage")?;
    let config_class = AnyClass::get(c"NSImageSymbolConfiguration")?;
    // A class method: ask the metaclass.
    if !ns_image
        .metaclass()
        .responds_to(sel!(imageWithSystemSymbolName:accessibilityDescription:))
    {
        return None;
    }
    let name = NSString::from_str(name);
    let none: Option<&NSString> = None;
    // SAFETY: class methods of NSImage / NSImageSymbolConfiguration (macOS
    // 11+, checked above) with their documented argument types.
    let image: Option<Retained<AnyObject>> = unsafe {
        msg_send![ns_image, imageWithSystemSymbolName: &*name, accessibilityDescription: none]
    };
    let image = image?;
    // Symbols are sized in points; drawn at 1x, a point is a pixel here.
    let point_size = px as f64 * 0.78;
    let config: Option<Retained<AnyObject>> = unsafe {
        msg_send![config_class, configurationWithPointSize: point_size, weight: weight.ns()]
    };
    let image: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*image, imageWithSymbolConfiguration: &*config?] };
    let image = image?;
    let size: CGSize = unsafe { msg_send![&*image, size] };
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let null_rect: *mut CGRect = std::ptr::null_mut();
    let null_obj: Option<&AnyObject> = None;
    // SAFETY: the returned CGImage is owned by the NSImage (alive here).
    let cg: *const CGImage = unsafe {
        msg_send![&*image, CGImageForProposedRect: null_rect, context: null_obj, hints: null_obj]
    };
    // SAFETY: null or a valid CGImage that `image` keeps alive.
    let cg = unsafe { cg.as_ref() }?;
    // Fit the symbol's own shape in the square, keeping its proportions.
    let fit = (px as f64 / size.width).min(px as f64 / size.height);
    let (dw, dh) = (size.width * fit, size.height * fit);
    // RGBA, then its alpha: an alpha-only context draws symbol images as
    // outlines.
    let space = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: null data = CoreGraphics owns the buffer; sizes are ours.
    let ctx = unsafe {
        CGBitmapContextCreate(std::ptr::null_mut(), px, px, 8, px * 4, Some(&space), info)
    }?;
    let rect = CGRect::new(
        CGPoint::new((px as f64 - dw) / 2.0, (px as f64 - dh) / 2.0),
        CGSize::new(dw, dh),
    );
    CGContext::draw_image(Some(&ctx), rect, Some(cg));
    let data = CGBitmapContextGetData(Some(&ctx)) as *const u32;
    if data.is_null() {
        return None;
    }
    // SAFETY: px*px pixels owned by `ctx`, alive here.
    let pixels = unsafe { std::slice::from_raw_parts(data, px * px) };
    let alpha: Vec<u8> = pixels.iter().map(|p| (p >> 24) as u8).collect();
    alpha.iter().any(|&a| a > 0).then_some((px, px, alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_system_symbols() {
        let m = mask("plus", 32, Weight::Regular).expect("plus");
        assert_eq!((m.w, m.h), (32, 32));
        assert!(m.data.iter().any(|&a| a > 200), "ink");
        // The middle of a plus is inked, a corner isn't.
        assert!(m.data[16 * 32 + 16] > 100);
        assert_eq!(m.data[0], 0);
        assert!(mask("no.such.symbol.ring", 32, Weight::Regular).is_none());
    }
}
