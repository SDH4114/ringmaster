//! Shows a CPU-drawn frame in a window: a CALayer on the window's view
//! whose contents is a CGImage of our pixel buffer. Replaces softbuffer
//! because softbuffer drops the alpha channel, and Ringmaster needs it for
//! `background_opacity` (Ghostty's background-opacity).

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{MainThreadMarker, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::NSObject;
use objc2_quartz_core::{CALayer, CATransaction};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

pub struct Presenter {
    root: Retained<CALayer>,
    layer: Retained<CALayer>,
    color_space: CFRetained<CGColorSpace>,
}

impl Presenter {
    /// Makes the window's view layer-backed and adds our layer to it.
    pub fn new(window: &Window) -> Result<Presenter, String> {
        MainThreadMarker::new().ok_or("windows can only be drawn from the main thread")?;
        let handle = window.window_handle().map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(h) = handle.as_raw() else {
            return Err("not an AppKit window".into());
        };
        // SAFETY: winit guarantees a valid NSView for a live window; we're
        // on the main thread.
        let view: &NSObject = unsafe { h.ns_view.cast().as_ref() };
        let root: Option<Retained<CALayer>> = unsafe {
            let _: () = msg_send![view, setWantsLayer: Bool::YES];
            msg_send![view, layer]
        };
        let root = root.ok_or("the view has no layer")?;
        let layer = CALayer::new();
        // Top-left origin, like our buffer.
        layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        layer.setGeometryFlipped(true);
        layer.setOpaque(false);
        root.addSublayer(&layer);
        let color_space = CGColorSpace::new_device_rgb().ok_or("no RGB color space")?;
        Ok(Presenter {
            root,
            layer,
            color_space,
        })
    }

    /// Shows `buf` (0x00RRGGBB, `width`×`height` pixels). Pixels exactly
    /// equal to one of `backgrounds` (the terminal's and the interface's
    /// background) get `opacity`; everything else is opaque.
    pub fn present(
        &self,
        buf: &[u32],
        width: usize,
        height: usize,
        backgrounds: &[u32],
        opacity: f32,
    ) {
        if width == 0 || height == 0 || buf.len() < width * height {
            return;
        }
        let pixels: Box<[u32]> = if opacity >= 1.0 {
            buf[..width * height].into()
        } else {
            see_through(&buf[..width * height], backgrounds, opacity)
        };

        unsafe extern "C-unwind" fn release(_: *mut c_void, data: NonNull<c_void>, size: usize) {
            let slice = ptr::slice_from_raw_parts_mut(data.cast::<u32>().as_ptr(), size / 4);
            // SAFETY: the same boxed slice we leaked below.
            drop(unsafe { Box::from_raw(slice) });
        }
        let len = pixels.len() * 4;
        let data = Box::into_raw(pixels).cast::<c_void>();
        // SAFETY: data/len describe the leaked slice; `release` frees it.
        let Some(provider) =
            (unsafe { CGDataProvider::with_data(ptr::null_mut(), data, len, Some(release)) })
        else {
            return;
        };
        let alpha = if opacity >= 1.0 {
            CGImageAlphaInfo::NoneSkipFirst
        } else {
            CGImageAlphaInfo::PremultipliedFirst
        };
        let info = CGBitmapInfo(alpha.0 | CGImageByteOrderInfo::Order32Little.0);
        // SAFETY: sizes match the buffer (8 bits per channel, 4 bytes/px).
        let image = unsafe {
            CGImage::new(
                width,
                height,
                8,
                32,
                width * 4,
                Some(&self.color_space),
                info,
                Some(&provider),
                ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        };
        let Some(image) = image else { return };
        // No implicit fade animation between frames.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setFrame(self.root.bounds());
        self.layer.setContentsScale(self.root.contentsScale());
        // SAFETY: a CGImage is valid layer contents.
        unsafe { self.layer.setContents(Some(image.as_ref())) };
        CATransaction::commit();
    }
}

/// The pixels with `backgrounds` at `opacity`, the rest opaque.
fn see_through(buf: &[u32], backgrounds: &[u32], opacity: f32) -> Box<[u32]> {
    let clear: Vec<(u32, u32)> = backgrounds
        .iter()
        .map(|&b| (b, premultiply(b, opacity)))
        .collect();
    buf.iter()
        .map(|&p| {
            clear
                .iter()
                .find(|(b, _)| *b == p)
                .map_or(p | 0xff00_0000, |(_, c)| *c)
        })
        .collect()
}

/// 0x00RRGGBB at `opacity` → premultiplied 0xAARRGGBB.
fn premultiply(rgb: u32, opacity: f32) -> u32 {
    let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    let ch = |shift: u32| (((rgb >> shift) & 0xff) * a + 127) / 255;
    (a << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::{premultiply, see_through};

    #[test]
    fn only_backgrounds_are_see_through() {
        let px = see_through(&[0x111111, 0x222222, 0xff0000], &[0x111111, 0x222222], 0.5);
        assert_eq!(px[0] >> 24, 0x80);
        assert_eq!(px[1] >> 24, 0x80);
        assert_eq!(px[2], 0xffff0000, "text and colored cells stay solid");
    }

    #[test]
    fn premultiplies() {
        assert_eq!(premultiply(0x00ff8000, 1.0), 0xffff8000);
        assert_eq!(premultiply(0x00ff8000, 0.0), 0);
        assert_eq!(premultiply(0x00ffffff, 0.5), 0x80808080);
    }
}
