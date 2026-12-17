//! What a frame draws. The renderer and the interface draw through a
//! `Frame`, which either writes pixels right away (CPU: tests, and the
//! fallback when there is no GPU) or records a `Scene`: a list of
//! rectangles, glyph masks and color pictures in drawing order that a GPU
//! backend renders (Metal on macOS, `metal.rs`; a wgpu backend for Linux
//! and Windows would render the same list).
//!
//! Everything is already clipped and placed 1:1 in window pixels, so a
//! backend only copies texels: no scaling, no clip rectangles.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::layout::Rect;

/// A fresh id for a mask or picture (GPU caches key their textures by it).
pub fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Coverage 0..=255 (a glyph), tinted when drawn.
pub struct Mask {
    pub id: u64,
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(w: usize, h: usize, data: Vec<u8>) -> Arc<Mask> {
        debug_assert_eq!(data.len(), w * h);
        Arc::new(Mask {
            id: next_id(),
            w,
            h,
            data,
        })
    }
}

/// A color picture: premultiplied 0xAARRGGBB (emoji, logos, images).
pub struct Pic {
    pub id: u64,
    pub w: usize,
    pub h: usize,
    pub data: Vec<u32>,
}

impl Pic {
    pub fn new(w: usize, h: usize, data: Vec<u32>) -> Arc<Pic> {
        debug_assert_eq!(data.len(), w * h);
        Arc::new(Pic {
            id: next_id(),
            w,
            h,
            data,
        })
    }
}

/// One drawing step, in window pixels. `src` is (x, y) inside the mask or
/// picture; the size is the step's `w`×`h`.
#[derive(Clone)]
pub enum Prim {
    /// `color` (0x00RRGGBB) at `alpha` over what is there.
    Rect {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        color: u32,
        alpha: u8,
    },
    /// Part of a mask, tinted `color`, at `alpha` (a fading panel).
    Mask {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        mask: Arc<Mask>,
        src: (u32, u32),
        color: u32,
        alpha: u8,
    },
    /// Part of a picture, over what is there, at `alpha`.
    Pic {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        pic: Arc<Pic>,
        src: (u32, u32),
        alpha: u8,
    },
}

/// A point in a scene's lists (see `Frame::mark`).
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    lens: [usize; 3],
    glass: usize,
}

/// What one panel drew in a frame, per layer, with its glass.
#[derive(Clone, Default)]
pub struct Drawn {
    pub layers: [Vec<Prim>; 3],
    pub glass: Vec<Glass>,
}

impl Drawn {
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(Vec::is_empty) && self.glass.is_empty()
    }
}

#[derive(Clone, Default)]
pub struct Scene {
    pub width: usize,
    pub height: usize,
    pub prims: Vec<Prim>,
    /// Drawn in a second layer above the bars' glass (the sidebar, tab
    /// row and bottom bar: their text, icons, highlights).
    pub over: Vec<Prim>,
    /// A third layer above the floating panels' glass (menus, palette,
    /// settings, toasts): their content.
    pub top: Vec<Prim>,
    /// Liquid Glass panels between the layers, in pixels.
    pub glass: Vec<Glass>,
    layer: u8,
}

/// A Liquid Glass panel: a rounded rectangle in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glass {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub radius: usize,
    /// 1: under `over` (bars), 2: under `top` (floating panels).
    pub level: u8,
    /// 255 = shown; less while it fades in.
    pub alpha: u8,
}

impl Scene {
    /// Empties it for a new frame of this size (keeps the allocation).
    pub fn reset(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.prims.clear();
        self.over.clear();
        self.top.clear();
        self.glass.clear();
        self.layer = 0;
    }

    fn list(&mut self) -> &mut Vec<Prim> {
        match self.layer {
            0 => &mut self.prims,
            1 => &mut self.over,
            _ => &mut self.top,
        }
    }
}

enum Target<'a> {
    Pixels(&'a mut [u32]),
    Scene(&'a mut Scene),
}

/// Where a frame is drawn: 0x00RRGGBB pixels, or a scene for the GPU.
pub struct Frame<'a> {
    pub width: usize,
    pub height: usize,
    target: Target<'a>,
    /// Everything drawn is this see-through (255 = solid) and moved by
    /// `shift` pixels: a panel that appears (see `set_motion`).
    fade: u8,
    shift: (isize, isize),
}

/// The part of a `w`×`h` box at (x, y) inside `clip` (and the frame):
/// (x, y, w, h) in the frame and the offset into the box.
fn cut(
    clip: Rect,
    (fw, fh): (usize, usize),
    (x, y): (isize, isize),
    (w, h): (usize, usize),
) -> Option<(usize, usize, usize, usize, usize, usize)> {
    let cx0 = clip.x.min(fw) as isize;
    let cy0 = clip.y.min(fh) as isize;
    let cx1 = (clip.x + clip.w).min(fw) as isize;
    let cy1 = (clip.y + clip.h).min(fh) as isize;
    let x0 = x.max(cx0);
    let y0 = y.max(cy0);
    let x1 = (x + w as isize).min(cx1);
    let y1 = (y + h as isize).min(cy1);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    Some((
        x0 as usize,
        y0 as usize,
        (x1 - x0) as usize,
        (y1 - y0) as usize,
        (x0 - x) as usize,
        (y0 - y) as usize,
    ))
}

impl<'a> Frame<'a> {
    pub fn pixels(buf: &'a mut [u32], width: usize, height: usize) -> Frame<'a> {
        debug_assert!(buf.len() >= width * height);
        Frame {
            width,
            height,
            target: Target::Pixels(buf),
            fade: 255,
            shift: (0, 0),
        }
    }

    pub fn scene(scene: &'a mut Scene) -> Frame<'a> {
        Frame {
            width: scene.width,
            height: scene.height,
            target: Target::Scene(scene),
            fade: 255,
            shift: (0, 0),
        }
    }

    /// The pixels, when drawing on the CPU.
    pub fn buf_mut(&mut self) -> Option<&mut [u32]> {
        match &mut self.target {
            Target::Pixels(buf) => Some(buf),
            Target::Scene(_) => None,
        }
    }

    /// From now on, draw in layer 0 (terminals), 1 (on the bars' glass)
    /// or 2 (on floating panels' glass). GPU only: the CPU frame has one.
    /// Draws what follows at `fade` (255 = solid) moved by `shift`
    /// pixels, clips and glass included: a panel's appear animation.
    /// `set_motion(255, (0, 0))` ends it.
    pub fn set_motion(&mut self, fade: u8, shift: (isize, isize)) {
        self.fade = fade;
        self.shift = shift;
    }

    /// The current motion's fade.
    pub fn fade(&self) -> u8 {
        self.fade
    }

    /// The current motion's shift (hits move with it).
    pub fn shift(&self) -> (isize, isize) {
        self.shift
    }

    /// `clip` and (x, y) moved by the current shift.
    fn moved(&self, clip: Rect, x: isize, y: isize) -> (Rect, isize, isize) {
        let (dx, dy) = self.shift;
        if (dx, dy) == (0, 0) {
            return (clip, x, y);
        }
        let mv = |v: usize, d: isize| (v as isize + d).max(0) as usize;
        let clip = Rect {
            x: mv(clip.x, dx),
            y: mv(clip.y, dy),
            ..clip
        };
        (clip, x + dx, y + dy)
    }

    pub fn set_layer(&mut self, layer: u8) {
        if let Target::Scene(s) = &mut self.target {
            s.layer = layer.min(2);
        }
    }

    /// The layer being drawn in.
    pub fn layer(&self) -> u8 {
        match &self.target {
            Target::Scene(s) => s.layer,
            Target::Pixels(_) => 0,
        }
    }

    /// Asks for a Liquid Glass panel under what is drawn on top; false on
    /// the CPU (no glass there: draw a solid panel instead).
    pub fn glass(&mut self, g: Glass) -> bool {
        let (dx, dy) = self.shift;
        let g = Glass {
            x: (g.x as isize + dx).max(0) as usize,
            y: (g.y as isize + dy).max(0) as usize,
            alpha: (u32::from(g.alpha) * u32::from(self.fade) / 255) as u8,
            ..g
        };
        match &mut self.target {
            Target::Scene(s) => {
                s.glass.push(g);
                true
            }
            Target::Pixels(_) => false,
        }
    }

    /// Cached terminal drawings contain absolute pixels; only reuse them
    /// outside a panel's fade/translation and in the same scene layer.
    pub fn cache_layer(&self) -> Option<u8> {
        match &self.target {
            Target::Scene(s) if self.fade == 255 && self.shift == (0, 0) => Some(s.layer),
            _ => None,
        }
    }

    /// Appends an unchanged drawing with matching size, layer and motion.
    pub fn append(&mut self, d: &Drawn) {
        if let Target::Scene(s) = &mut self.target {
            s.prims.extend_from_slice(&d.layers[0]);
            s.over.extend_from_slice(&d.layers[1]);
            s.top.extend_from_slice(&d.layers[2]);
            s.glass.extend_from_slice(&d.glass);
        }
    }

    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Where each list of the scene stands now (None when drawing pixels):
    /// `drawn_since` takes what is drawn after it.
    pub fn mark(&self) -> Option<Mark> {
        match &self.target {
            Target::Scene(s) => Some(Mark {
                lens: [s.prims.len(), s.over.len(), s.top.len()],
                glass: s.glass.len(),
            }),
            Target::Pixels(_) => None,
        }
    }

    /// Everything drawn since `m` (a panel), to show again as it leaves.
    pub fn drawn_since(&self, m: Mark) -> Drawn {
        let Target::Scene(s) = &self.target else {
            return Drawn::default();
        };
        let tail = |v: &Vec<Prim>, from: usize| v.get(from..).unwrap_or_default().to_vec();
        Drawn {
            layers: [
                tail(&s.prims, m.lens[0]),
                tail(&s.over, m.lens[1]),
                tail(&s.top, m.lens[2]),
            ],
            glass: s.glass.get(m.glass..).unwrap_or_default().to_vec(),
        }
    }

    /// Draws `d` again in its layers, `fade` see-through (255 = as it
    /// was) and moved by `shift`, cut to the frame. No hits: a leaving
    /// panel takes no clicks.
    pub fn replay(&mut self, d: &Drawn, fade: u8, shift: (isize, isize)) {
        let (fw, fh) = self.size();
        let Target::Scene(s) = &mut self.target else {
            return;
        };
        let scale = |a: u8| (u32::from(a) * u32::from(fade) / 255) as u8;
        // A box moved by `shift` and cut to the frame: (x, y, w, h, how
        // much was cut at the left and top).
        let place = |x: u32, y: u32, w: u32, h: u32| {
            let (x0, y0) = (x as isize + shift.0, y as isize + shift.1);
            let (cl, ct) = ((-x0).max(0), (-y0).max(0));
            let (x1, y1) = (
                (x0 + w as isize).min(fw as isize),
                (y0 + h as isize).min(fh as isize),
            );
            let (x0, y0) = (x0.max(0), y0.max(0));
            (x1 > x0 && y1 > y0).then_some((
                x0 as u32,
                y0 as u32,
                (x1 - x0) as u32,
                (y1 - y0) as u32,
                cl as u32,
                ct as u32,
            ))
        };
        for (layer, prims) in d.layers.iter().enumerate() {
            let list = match layer {
                0 => &mut s.prims,
                1 => &mut s.over,
                _ => &mut s.top,
            };
            for prim in prims {
                let moved = match prim {
                    Prim::Rect {
                        x,
                        y,
                        w,
                        h,
                        color,
                        alpha,
                    } => place(*x, *y, *w, *h).map(|(x, y, w, h, _, _)| Prim::Rect {
                        x,
                        y,
                        w,
                        h,
                        color: *color,
                        alpha: scale(*alpha),
                    }),
                    Prim::Mask {
                        x,
                        y,
                        w,
                        h,
                        mask,
                        src,
                        color,
                        alpha,
                    } => place(*x, *y, *w, *h).map(|(x, y, w, h, cl, ct)| Prim::Mask {
                        x,
                        y,
                        w,
                        h,
                        mask: mask.clone(),
                        src: (src.0 + cl, src.1 + ct),
                        color: *color,
                        alpha: scale(*alpha),
                    }),
                    Prim::Pic {
                        x,
                        y,
                        w,
                        h,
                        pic,
                        src,
                        alpha,
                    } => place(*x, *y, *w, *h).map(|(x, y, w, h, cl, ct)| Prim::Pic {
                        x,
                        y,
                        w,
                        h,
                        pic: pic.clone(),
                        src: (src.0 + cl, src.1 + ct),
                        alpha: scale(*alpha),
                    }),
                };
                if let Some(p) = moved {
                    list.push(p);
                }
            }
        }
        for g in &d.glass {
            s.glass.push(Glass {
                x: (g.x as isize + shift.0).max(0) as usize,
                y: (g.y as isize + shift.1).max(0) as usize,
                alpha: scale(g.alpha),
                ..*g
            });
        }
    }

    /// Fills a box with `color`, cut to `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn fill(&mut self, clip: Rect, x: usize, y: usize, w: usize, h: usize, color: u32) {
        self.shade(clip, x, y, w, h, color, 255);
    }

    /// `color` at `alpha` over a box, cut to `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn shade(
        &mut self,
        clip: Rect,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        color: u32,
        alpha: u8,
    ) {
        let alpha = (u32::from(alpha) * u32::from(self.fade) / 255) as u8;
        if alpha == 0 {
            return;
        }
        let (clip, x, y) = self.moved(clip, x as isize, y as isize);
        let Some((x, y, w, h, _, _)) = cut(clip, self.size(), (x, y), (w, h)) else {
            return;
        };
        let stride = self.width;
        match &mut self.target {
            Target::Pixels(buf) => {
                for row in y..y + h {
                    let line = &mut buf[row * stride + x..row * stride + x + w];
                    if alpha == 255 {
                        line.fill(color);
                    } else {
                        for px in line {
                            *px = blend(*px, color, alpha);
                        }
                    }
                }
            }
            Target::Scene(s) => s.list().push(Prim::Rect {
                x: x as u32,
                y: y as u32,
                w: w as u32,
                h: h as u32,
                color: color & 0xff_ffff,
                alpha,
            }),
        }
    }

    /// A mask with its top-left at (x, y), tinted `color`, cut to `clip`.
    pub fn mask(&mut self, clip: Rect, mask: &Arc<Mask>, x: isize, y: isize, color: u32) {
        let fade = self.fade;
        if fade == 0 {
            return;
        }
        let (clip, x, y) = self.moved(clip, x, y);
        let Some((x, y, w, h, sx, sy)) = cut(clip, self.size(), (x, y), (mask.w, mask.h)) else {
            return;
        };
        let stride = self.width;
        match &mut self.target {
            Target::Pixels(buf) => {
                for row in 0..h {
                    let src = &mask.data[(sy + row) * mask.w + sx..][..w];
                    let dst = &mut buf[(y + row) * stride + x..][..w];
                    for (d, &a) in dst.iter_mut().zip(src) {
                        if a != 0 {
                            let a = (u32::from(a) * u32::from(fade) / 255) as u8;
                            *d = blend(*d, color, a);
                        }
                    }
                }
            }
            Target::Scene(s) => s.list().push(Prim::Mask {
                x: x as u32,
                y: y as u32,
                w: w as u32,
                h: h as u32,
                mask: mask.clone(),
                src: (sx as u32, sy as u32),
                color: color & 0xff_ffff,
                alpha: fade,
            }),
        }
    }

    /// Part `src` (x, y, w, h) of a picture with its top-left at (x, y),
    /// cut to `clip`.
    pub fn pic(
        &mut self,
        clip: Rect,
        pic: &Arc<Pic>,
        src: (usize, usize, usize, usize),
        x: isize,
        y: isize,
    ) {
        let fade = self.fade;
        if fade == 0 {
            return;
        }
        let (clip, x, y) = self.moved(clip, x, y);
        let (px, py, pw, ph) = src;
        let pw = pw.min(pic.w.saturating_sub(px));
        let ph = ph.min(pic.h.saturating_sub(py));
        let Some((x, y, w, h, sx, sy)) = cut(clip, self.size(), (x, y), (pw, ph)) else {
            return;
        };
        let (sx, sy) = (px + sx, py + sy);
        let stride = self.width;
        match &mut self.target {
            Target::Pixels(buf) => {
                for row in 0..h {
                    let src = &pic.data[(sy + row) * pic.w + sx..][..w];
                    let dst = &mut buf[(y + row) * stride + x..][..w];
                    for (d, &p) in dst.iter_mut().zip(src) {
                        if p >> 24 != 0 {
                            *d = over_premultiplied(*d, scale_premultiplied(p, fade));
                        }
                    }
                }
            }
            Target::Scene(s) => s.list().push(Prim::Pic {
                x: x as u32,
                y: y as u32,
                w: w as u32,
                h: h as u32,
                pic: pic.clone(),
                src: (sx as u32, sy as u32),
                alpha: fade,
            }),
        }
    }
}

/// Mix `top` over `under` with coverage `a` (0..=255).
pub fn blend(under: u32, top: u32, a: u8) -> u32 {
    let a = a as u32;
    let mix = |shift: u32| {
        let u = (under >> shift) & 0xff;
        let t = (top >> shift) & 0xff;
        ((t * a + u * (255 - a)) / 255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

/// Premultiplied 0xAARRGGBB `top` over opaque 0x00RRGGBB `under`.
/// A premultiplied pixel at `alpha` (every channel scaled).
pub fn scale_premultiplied(p: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return p;
    }
    let a = u32::from(alpha);
    let ch = |shift: u32| ((((p >> shift) & 0xff) * a) / 255) << shift;
    ch(24) | ch(16) | ch(8) | ch(0)
}

pub fn over_premultiplied(under: u32, top: u32) -> u32 {
    let a = top >> 24;
    let mix = |shift: u32| {
        let u = (under >> shift) & 0xff;
        let t = (top >> shift) & 0xff;
        (t + u * (255 - a) / 255).min(255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_split_the_scene() {
        let mut scene = Scene::default();
        scene.reset(10, 10);
        let all = Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        };
        {
            let mut f = Frame::scene(&mut scene);
            f.fill(all, 0, 0, 2, 2, 1);
            f.set_layer(1);
            assert!(f.glass(Glass {
                x: 1,
                y: 1,
                w: 5,
                h: 5,
                radius: 2,
                level: 1,
                alpha: 255,
            }));
            f.fill(all, 0, 0, 2, 2, 2);
            f.set_layer(2);
            f.fill(all, 0, 0, 2, 2, 3);
            f.fill(all, 0, 0, 2, 2, 3);
        }
        assert_eq!(
            (
                scene.prims.len(),
                scene.over.len(),
                scene.top.len(),
                scene.glass.len()
            ),
            (1, 1, 2, 1)
        );
        scene.reset(10, 10);
        assert!(scene.over.is_empty() && scene.glass.is_empty());
        let mut px = vec![0u32; 100];
        let mut f = Frame::pixels(&mut px, 10, 10);
        assert!(
            !f.glass(Glass {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
                radius: 0,
                level: 1,
                alpha: 255,
            }),
            "no glass on the CPU"
        );
    }

    fn whole(w: usize, h: usize) -> Rect {
        Rect { x: 0, y: 0, w, h }
    }

    #[test]
    fn pixels_and_scene_cut_the_same() {
        let clip = Rect {
            x: 1,
            y: 1,
            w: 3,
            h: 2,
        };
        let mut buf = vec![0u32; 5 * 4];
        let mut f = Frame::pixels(&mut buf, 5, 4);
        f.fill(clip, 0, 0, 10, 10, 7);
        assert_eq!(&buf[5..10], &[0, 7, 7, 7, 0]);
        assert_eq!(&buf[15..20], &[0; 5], "row 3 is outside the clip");

        let mut s = Scene::default();
        s.reset(5, 4);
        let mut f = Frame::scene(&mut s);
        f.fill(clip, 0, 0, 10, 10, 7);
        let m = Mask::new(3, 3, vec![255; 9]);
        f.mask(clip, &m, -1, 0, 0xff0000);
        f.mask(whole(5, 4), &m, 10, 10, 0xff0000);
        assert_eq!(s.prims.len(), 2, "the box off the frame is dropped");
        match &s.prims[0] {
            Prim::Rect { x, y, w, h, .. } => assert_eq!((*x, *y, *w, *h), (1, 1, 3, 2)),
            _ => panic!("a rect"),
        }
        match &s.prims[1] {
            Prim::Mask {
                x, y, w, h, src, ..
            } => {
                assert_eq!((*x, *y, *w, *h), (1, 1, 1, 2));
                assert_eq!(*src, (2, 1), "cut from the mask's right part");
            }
            _ => panic!("a mask"),
        }
    }

    #[test]
    fn motion_fades_and_moves_what_follows() {
        let mut buf = vec![0u32; 4];
        let all = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 1,
        };
        let mut f = Frame::pixels(&mut buf, 4, 1);
        f.set_motion(128, (2, 0));
        f.fill(all, 0, 0, 1, 1, 0xff_ffff);
        let mask = Mask::new(1, 1, vec![255]);
        f.mask(all, &mask, 1, 0, 0xff_ffff);
        f.set_motion(255, (0, 0));
        f.fill(all, 0, 0, 1, 1, 0x00_00ff);
        assert_eq!(buf[0], 0xff, "after the motion: in place, solid");
        assert_eq!(buf[1], 0, "the moved box left its place");
        assert_eq!(buf[2], 0x80_8080, "half see-through, two pixels on");
        assert_eq!(buf[3], 0x80_8080, "the mask too");
        let mut scene = Scene::default();
        scene.reset(4, 1);
        let mut f = Frame::scene(&mut scene);
        f.set_motion(64, (0, 0));
        f.mask(all, &mask, 0, 0, 1);
        match &scene.prims[0] {
            Prim::Mask { alpha, .. } => assert_eq!(*alpha, 64),
            _ => panic!("a mask"),
        }
    }

    #[test]
    fn pictures_draw_their_part() {
        let pic = Pic::new(2, 2, vec![0xff_000001, 0xff_000002, 0xff_000003, 0]);
        let mut buf = vec![9u32; 3 * 3];
        let mut f = Frame::pixels(&mut buf, 3, 3);
        f.pic(whole(3, 3), &pic, (1, 0, 1, 2), 0, 0);
        assert_eq!(
            buf,
            [2, 9, 9, 9, 9, 9, 9, 9, 9],
            "a clear pixel keeps what is under it"
        );
        let mut buf = vec![0u32; 3 * 3];
        let mut f = Frame::pixels(&mut buf, 3, 3);
        f.shade(whole(3, 3), 0, 0, 1, 1, 0xffffff, 255);
        f.shade(whole(3, 3), 1, 0, 1, 1, 0xffffff, 0);
        assert_eq!(&buf[..2], &[0xffffff, 0]);
    }

    #[test]
    fn blend_endpoints() {
        assert_eq!(blend(0x000000, 0xffffff, 255), 0xffffff);
        assert_eq!(blend(0x123456, 0xffffff, 0), 0x123456);
        assert_eq!(over_premultiplied(0x123456, 0xff_ff0000), 0xff0000);
        assert_eq!(over_premultiplied(0x123456, 0), 0x123456);
        assert_eq!(over_premultiplied(0x000000, 0x80_800000), 0x800000);
    }
}
