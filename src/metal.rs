//! GPU rendering on macOS with Metal: draws a `Scene` (rectangles, glyph
//! masks, color pictures) into a CAMetalLayer on the window's view.
//!
//! One `Gpu` is shared by all windows: the device, the shader pipeline and
//! two texture atlases (glyph masks in R8, small pictures in BGRA8). Each
//! window has a `Surface` (its layer). Every prim of the scene becomes one
//! instance of a quad; the fragment shader reads texels 1:1 (no sampling),
//! so the result matches the CPU renderer. Big pictures (kitty images) get
//! their own texture.
//!
//! Frames are encoded and shown on a render thread (`Renderer`): the main
//! thread builds the scene and hands it over (the newest frame per window
//! wins). While a window resizes, frames are drawn on the main thread
//! instead, inside the window's Core Animation transaction, so content
//! never lags the window's frame. `RING_RENDER_THREAD=0` draws every frame
//! on the main thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{MainThreadMarker, msg_send};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_core_graphics::CGColorSpace;
use objc2_foundation::{NSObject, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLSize,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{CALayer, CAMetalDrawable, CAMetalLayer, CATransaction};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::engine::scene::{Prim, Scene};

const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Inst {
    float2 pos;
    float2 size;
    uint2 src;
    uint kind;
    uint color;
};

struct VOut {
    float4 position [[position]];
    float2 origin [[flat]];
    uint2 src [[flat]];
    uint kind [[flat]];
    float4 color [[flat]];
};

vertex VOut vmain(uint vid [[vertex_id]], uint iid [[instance_id]],
                  const device Inst *insts [[buffer(0)]],
                  constant float2 &view [[buffer(1)]]) {
    Inst i = insts[iid];
    float2 corner = float2(float(vid & 1), float(vid >> 1));
    float2 p = i.pos + corner * i.size;
    VOut o;
    o.position = float4(p.x / view.x * 2.0 - 1.0, 1.0 - p.y / view.y * 2.0, 0.0, 1.0);
    o.origin = i.pos;
    o.src = i.src;
    o.kind = i.kind;
    o.color = float4(float((i.color >> 16) & 0xff), float((i.color >> 8) & 0xff),
                     float(i.color & 0xff), float(i.color >> 24)) / 255.0;
    return o;
}

fragment float4 fmain(VOut in [[stage_in]],
                      texture2d<float, access::read> masks [[texture(0)]],
                      texture2d<float, access::read> pics [[texture(1)]]) {
    if (in.kind == 0) {
        return float4(in.color.rgb * in.color.a, in.color.a);
    }
    uint2 t = in.src + uint2(in.position.xy - in.origin);
    if (in.kind == 1) {
        float a = masks.read(t).r * in.color.a;
        return float4(in.color.rgb * a, a);
    }
    // Premultiplied: a fading picture scales every channel.
    return pics.read(t) * in.color.a;
}
"#;

/// One quad (must match `Inst` in the shader: 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Inst {
    pos: [f32; 2],
    size: [f32; 2],
    src: [u32; 2],
    /// 0 = color, 1 = mask, 2 = picture.
    kind: u32,
    /// 0xAARRGGBB, straight alpha.
    color: u32,
}

/// A run of instances drawn with one picture texture (None = the atlas).
struct Call {
    start: usize,
    count: usize,
    texture: Option<u64>,
}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// Pictures up to this size go in the atlas; bigger ones get a texture.
const ATLAS_PIC_MAX: usize = 512;
const ATLAS_SIZE: usize = 2048;
/// A big texture unused for this many frames is dropped.
const BIG_KEEP_FRAMES: u64 = 240;
/// With more pixels than this in them (256 MB) they go sooner: a film in
/// the terminal is a new texture each frame.
const BIG_PIXELS: usize = 64 * 1024 * 1024;

/// Shelf packing into one texture; slots are keyed by mask/picture id.
struct Atlas {
    texture: Texture,
    size: usize,
    bytes_per_px: usize,
    /// (top, height, used width).
    shelves: Vec<(usize, usize, usize)>,
    bottom: usize,
    slots: HashMap<u64, (u32, u32)>,
}

impl Atlas {
    fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        format: MTLPixelFormat,
        bytes_per_px: usize,
    ) -> Result<Atlas, String> {
        Ok(Atlas {
            texture: new_texture(device, format, ATLAS_SIZE, ATLAS_SIZE)?,
            size: ATLAS_SIZE,
            bytes_per_px,
            shelves: Vec::new(),
            bottom: 0,
            slots: HashMap::new(),
        })
    }

    fn clear(&mut self) {
        self.shelves.clear();
        self.bottom = 0;
        self.slots.clear();
    }

    /// Where `id` is, uploading `bytes` (`w`×`h`) first if it is new.
    /// None when the atlas is full.
    fn place(&mut self, id: u64, w: usize, h: usize, bytes: &[u8]) -> Option<(u32, u32)> {
        if let Some(&at) = self.slots.get(&id) {
            return Some(at);
        }
        let (x, y) = self.alloc(w, h)?;
        if w > 0 && h > 0 {
            upload(&self.texture, x, y, w, h, bytes, self.bytes_per_px);
        }
        let at = (x as u32, y as u32);
        self.slots.insert(id, at);
        Some(at)
    }

    fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        if w > self.size || h > self.size {
            return None;
        }
        // A shelf about as tall (glyphs of one font are), with room left.
        for shelf in &mut self.shelves {
            if shelf.1 >= h && shelf.1 <= h + h / 4 + 2 && shelf.2 + w <= self.size {
                let x = shelf.2;
                shelf.2 += w;
                return Some((x, shelf.0));
            }
        }
        if self.bottom + h > self.size {
            return None;
        }
        let y = self.bottom;
        self.shelves.push((y, h, w));
        self.bottom += h;
        Some((0, y))
    }
}

fn new_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    format: MTLPixelFormat,
    w: usize,
    h: usize,
) -> Result<Texture, String> {
    // SAFETY: a plain 2D texture descriptor with valid sizes.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            w.max(1),
            h.max(1),
            false,
        )
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    device
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| "Metal: no texture".to_string())
}

/// Copies `bytes` (rows of `w` pixels) into the texture at (x, y).
fn upload(texture: &Texture, x: usize, y: usize, w: usize, h: usize, bytes: &[u8], bpp: usize) {
    assert!(bytes.len() >= w * h * bpp);
    let region = MTLRegion {
        origin: MTLOrigin { x, y, z: 0 },
        size: MTLSize {
            width: w,
            height: h,
            depth: 1,
        },
    };
    let ptr = NonNull::new(bytes.as_ptr() as *mut c_void).expect("non-null slice");
    // SAFETY: the region lies inside the texture (the atlas placed it, or
    // it is the whole texture) and `bytes` holds `h` rows of `w * bpp`.
    unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, ptr, w * bpp) };
}

/// The window's Metal layers, shared with the render thread.
pub struct Surface(Arc<Layers>);

struct Layers {
    /// Tells frames of different windows apart in the mailbox.
    id: u64,
    root: Retained<CALayer>,
    layer: Retained<CAMetalLayer>,
    /// Above the bars' Liquid Glass: what sits on them.
    over: Retained<CAMetalLayer>,
    /// Above the floating panels' glass: menus, palette, settings.
    top: Retained<CAMetalLayer>,
    /// `over` / `top` with nothing to draw: hidden, their drawables shrunk
    /// to 1x1 so the full-window surfaces are freed (most frames have no
    /// floating panel, and a window without bars has nothing over the glass).
    idle: [AtomicBool; 2],
    /// What each layer shows now (a hash of its instances, the atlas
    /// generation and the size): an unchanged layer is not drawn again, so
    /// an agent's output redraws only the terminal layer, not the bars.
    shown: [AtomicU64; 3],
}

// SAFETY: Core Animation layers may be changed from any thread (changes
// outside the main thread go in explicit transactions, as `render` does),
// and CAMetalLayer hands out drawables on any thread. Frames of one
// window are drawn one at a time (the Gpu mutex).
unsafe impl Send for Layers {}
unsafe impl Sync for Layers {}

/// The renderer the windows use: the GPU state behind a lock, and the
/// render thread's mailbox.
pub struct Renderer {
    gpu: Arc<Mutex<Gpu>>,
    /// Frames waiting for the render thread, the newest per window.
    mailbox: Arc<(Mutex<HashMap<u64, Job>>, Condvar)>,
    threaded: bool,
}

struct Job {
    surface: Arc<Layers>,
    scene: Scene,
    backgrounds: Vec<u32>,
    opacity: f32,
}

impl Renderer {
    pub fn new() -> Result<Renderer, String> {
        let gpu = Arc::new(Mutex::new(Gpu::new()?));
        let mailbox: Arc<(Mutex<HashMap<u64, Job>>, Condvar)> = Arc::default();
        let threaded = std::env::var("RING_RENDER_THREAD").map_or(true, |v| v != "0");
        if threaded {
            let (gpu, mailbox) = (gpu.clone(), mailbox.clone());
            std::thread::Builder::new()
                .name("ring-render".into())
                .spawn(move || render_thread(&gpu, &mailbox))
                .map_err(|e| e.to_string())?;
        }
        Ok(Renderer {
            gpu,
            mailbox,
            threaded,
        })
    }

    pub fn surface(&self, window: &Window) -> Result<Surface, String> {
        self.lock().surface(window)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Gpu> {
        // A panic while drawing leaves the state usable: atlases are only
        // caches.
        self.gpu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows `scene` in the window: handed to the render thread, or drawn
    /// here when `sync` (a resize) or the thread is off.
    pub fn render(
        &self,
        surface: &Surface,
        scene: &Scene,
        backgrounds: &[u32],
        opacity: f32,
        sync: bool,
    ) {
        let (lock, wake) = &*self.mailbox;
        let mut jobs = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.threaded && !sync {
            jobs.insert(
                surface.0.id,
                Job {
                    surface: surface.0.clone(),
                    scene: scene.clone(),
                    backgrounds: backgrounds.to_vec(),
                    opacity,
                },
            );
            wake.notify_one();
            return;
        }
        // An older frame of this window still waiting would show after
        // this one: it's dropped. One being drawn finishes first (the lock).
        jobs.remove(&surface.0.id);
        drop(jobs);
        self.lock()
            .render(&surface.0, scene, backgrounds, opacity, sync);
    }
}

fn render_thread(gpu: &Mutex<Gpu>, mailbox: &(Mutex<HashMap<u64, Job>>, Condvar)) {
    let (lock, wake) = mailbox;
    loop {
        // The Gpu is taken before the job leaves the mailbox, so a frame is
        // always either waiting or being drawn (never in between: the main
        // thread's resize frames and the tests rely on that). The main
        // thread never holds the Gpu while it waits for the mailbox.
        let (job, mut gpu) = {
            let mut jobs = lock.lock().unwrap_or_else(|e| e.into_inner());
            while jobs.is_empty() {
                jobs = wake.wait(jobs).unwrap_or_else(|e| e.into_inner());
            }
            let gpu = gpu.lock().unwrap_or_else(|e| e.into_inner());
            let id = *jobs.keys().next().expect("not empty");
            (jobs.remove(&id).expect("listed"), gpu)
        };
        // A thread of our own has no autorelease pool: drawables and
        // command buffers would pile up without one per frame.
        objc2::rc::autoreleasepool(|_| {
            gpu.render(
                &job.surface,
                &job.scene,
                &job.backgrounds,
                job.opacity,
                false,
            );
        });
        drop(gpu);
    }
}

// SAFETY: Metal devices, queues, pipelines and textures may be used from
// any thread; the Gpu is only reached through its mutex, so two threads
// never encode with it (or touch its atlases) at once.
unsafe impl Send for Gpu {}

pub struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    masks: Atlas,
    pics: Atlas,
    /// Big pictures: (texture, last frame drawn).
    big: HashMap<u64, (Texture, u64)>,
    frame_no: u64,
    /// Bumped when an atlas is emptied (slots then hold other pictures).
    atlas_gen: u64,
    insts: Vec<Inst>,
    calls: Vec<Call>,
}

impl Gpu {
    /// The system's GPU, or Err when there is none (some VMs).
    pub fn new() -> Result<Gpu, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Metal: no GPU")?;
        let queue = device.newCommandQueue().ok_or("Metal: no command queue")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| format!("Metal shader: {}", e.localizedDescription()))?;
        let function = |name: &str| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| format!("Metal shader: no {name}"))
        };
        let desc = MTLRenderPipelineDescriptor::new();
        let (vertex, fragment) = (function("vmain")?, function("fmain")?);
        desc.setVertexFunction(Some(&vertex));
        desc.setFragmentFunction(Some(&fragment));
        // SAFETY: attachment 0 always exists.
        let color = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
        color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // Premultiplied "over".
        color.setBlendingEnabled(true);
        color.setSourceRGBBlendFactor(MTLBlendFactor::One);
        color.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&desc)
            .map_err(|e| format!("Metal pipeline: {}", e.localizedDescription()))?;
        let masks = Atlas::new(&device, MTLPixelFormat::R8Unorm, 1)?;
        let pics = Atlas::new(&device, MTLPixelFormat::BGRA8Unorm, 4)?;
        Ok(Gpu {
            device,
            queue,
            pipeline,
            masks,
            pics,
            big: HashMap::new(),
            frame_no: 0,
            atlas_gen: 0,
            insts: Vec::new(),
            calls: Vec::new(),
        })
    }

    /// Adds a Metal layer to the window's view.
    pub fn surface(&self, window: &Window) -> Result<Surface, String> {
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
        Ok(self.surface_on(root))
    }

    /// The three Metal layers inside `root`.
    fn surface_on(&self, root: Retained<CALayer>) -> Surface {
        let make = |z: f64| {
            let layer = CAMetalLayer::new();
            layer.setDevice(Some(&self.device));
            layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            layer.setFramebufferOnly(true);
            // Turned on only while the window resizes (`render`'s `sync`).
            layer.setPresentsWithTransaction(false);
            // The layers over the glass change rarely (they are drawn only
            // when they change): two full-window surfaces each instead of
            // three. The terminal layer keeps three, so typing never waits.
            if z > 0.0 {
                layer.setMaximumDrawableCount(2);
            }
            layer.setOpaque(false);
            layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
            // The same colors as the CPU path (device RGB, no matching).
            if let Some(space) = CGColorSpace::new_device_rgb() {
                layer.setColorspace(Some(&space));
            }
            layer.setZPosition(z);
            root.addSublayer(&layer);
            layer
        };
        // Glass views sit at z 5 (bars) and 20 (floating panels).
        let layer = make(-1.0);
        let over = make(10.0);
        let top = make(30.0);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Surface(Arc::new(Layers {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            root,
            layer,
            over,
            top,
            idle: Default::default(),
            shown: Default::default(),
        }))
    }

    /// Instances and draw calls for the scene. False when an atlas filled
    /// up and was emptied: build again (if `retry`), the earlier slots of
    /// this frame are gone.
    fn build(&mut self, prims: &[Prim], backgrounds: &[u32], opacity: f32, retry: bool) -> bool {
        self.insts.clear();
        self.calls.clear();
        let see_through = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
        let mut texture: Option<Option<u64>> = None;
        let mut start = 0;
        for prim in prims {
            let inst = match prim {
                Prim::Rect {
                    x,
                    y,
                    w,
                    h,
                    color,
                    alpha,
                } => {
                    // The background colors are see-through, like the CPU
                    // presenter does it (background_opacity).
                    let a = if *alpha == 255 && see_through < 255 && backgrounds.contains(color) {
                        see_through
                    } else {
                        *alpha as u32
                    };
                    Inst {
                        pos: [*x as f32, *y as f32],
                        size: [*w as f32, *h as f32],
                        src: [0, 0],
                        kind: 0,
                        color: a << 24 | color,
                    }
                }
                Prim::Mask {
                    x,
                    y,
                    w,
                    h,
                    mask,
                    src,
                    color,
                    alpha,
                } => {
                    let Some((ax, ay)) = self.masks.place(mask.id, mask.w, mask.h, &mask.data)
                    else {
                        if retry {
                            self.masks.clear();
                            return false;
                        }
                        continue;
                    };
                    Inst {
                        pos: [*x as f32, *y as f32],
                        size: [*w as f32, *h as f32],
                        src: [ax + src.0, ay + src.1],
                        kind: 1,
                        color: u32::from(*alpha) << 24 | color,
                    }
                }
                Prim::Pic {
                    x,
                    y,
                    w,
                    h,
                    pic,
                    src,
                    alpha,
                } => {
                    let bytes = as_bytes(&pic.data);
                    let (tex, at) = if pic.w <= ATLAS_PIC_MAX && pic.h <= ATLAS_PIC_MAX {
                        match self.pics.place(pic.id, pic.w, pic.h, bytes) {
                            Some(at) => (None, at),
                            None if retry => {
                                self.pics.clear();
                                return false;
                            }
                            None => continue,
                        }
                    } else {
                        let frame_no = self.frame_no;
                        let entry = match self.big.get_mut(&pic.id) {
                            Some(e) => e,
                            None => {
                                let Ok(t) = new_texture(
                                    &self.device,
                                    MTLPixelFormat::BGRA8Unorm,
                                    pic.w,
                                    pic.h,
                                ) else {
                                    continue;
                                };
                                upload(&t, 0, 0, pic.w, pic.h, bytes, 4);
                                self.big.entry(pic.id).or_insert((t, frame_no))
                            }
                        };
                        entry.1 = frame_no;
                        (Some(pic.id), (0, 0))
                    };
                    // Another picture texture: a new draw call.
                    if texture.is_some_and(|t| t != tex) {
                        self.calls.push(Call {
                            start,
                            count: self.insts.len() - start,
                            texture: texture.flatten(),
                        });
                        start = self.insts.len();
                    }
                    texture = Some(tex);
                    Inst {
                        pos: [*x as f32, *y as f32],
                        size: [*w as f32, *h as f32],
                        src: [at.0 + src.0, at.1 + src.1],
                        kind: 2,
                        color: u32::from(*alpha) << 24,
                    }
                }
            };
            self.insts.push(inst);
        }
        if self.insts.len() > start {
            self.calls.push(Call {
                start,
                count: self.insts.len() - start,
                texture: texture.flatten(),
            });
        }
        true
    }

    /// Instances for one layer; an atlas that filled up is emptied and the
    /// layer built again (a new atlas generation: earlier layers' slots
    /// now hold other pictures, so their fingerprints change too).
    fn build_layer(&mut self, prims: &[Prim], backgrounds: &[u32], opacity: f32) {
        if !self.build(prims, backgrounds, opacity, true) {
            self.atlas_gen += 1;
            self.build(prims, backgrounds, opacity, false);
        }
    }

    /// Identifies what the instances just built would draw.
    fn fingerprint(&self, width: usize, height: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (width, height, self.atlas_gen).hash(&mut h);
        // SAFETY: Inst is repr(C) plain data without padding (32 bytes).
        let bytes = unsafe {
            std::slice::from_raw_parts(
                self.insts.as_ptr().cast::<u8>(),
                std::mem::size_of_val(self.insts.as_slice()),
            )
        };
        bytes.hash(&mut h);
        for c in &self.calls {
            (c.start, c.count, c.texture).hash(&mut h);
        }
        h.finish()
    }

    /// Draws `scene` into the window's layers and shows them.
    /// `sync`: show the frame in the same Core Animation transaction as
    /// the window's own changes (while resizing, so content never lags the
    /// frame). Otherwise the drawable is presented by the GPU queue and
    /// the main thread doesn't wait for it.
    fn render(
        &mut self,
        surface: &Layers,
        scene: &Scene,
        backgrounds: &[u32],
        opacity: f32,
        sync: bool,
    ) {
        let (width, height) = (scene.width, scene.height);
        if width == 0 || height == 0 {
            return;
        }
        self.frame_no += 1;
        let frame_no = self.frame_no;
        self.big
            .retain(|_, (_, used)| used.saturating_add(BIG_KEEP_FRAMES) >= frame_no);
        let pixels: usize = self.big.values().map(|(t, _)| t.width() * t.height()).sum();
        if pixels > BIG_PIXELS {
            self.big.retain(|_, (_, used)| *used + 8 >= frame_no);
        }

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let size = CGSize::new(width as f64, height as f64);
        for (i, (layer, prims)) in [
            (&surface.layer, &scene.prims),
            (&surface.over, &scene.over),
            (&surface.top, &scene.top),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(idle) = i.checked_sub(1).map(|j| &surface.idle[j]) {
                if prims.is_empty() {
                    if !idle.swap(true, Ordering::Relaxed) {
                        layer.setHidden(true);
                        layer.setDrawableSize(CGSize::new(1.0, 1.0));
                    }
                    continue;
                }
                if idle.swap(false, Ordering::Relaxed) {
                    layer.setHidden(false);
                    surface.shown[i].store(0, Ordering::Relaxed);
                }
            }
            self.build_layer(prims, backgrounds, opacity);
            layer.setFrame(surface.root.bounds());
            layer.setContentsScale(surface.root.contentsScale());
            let print = self.fingerprint(width, height);
            if surface.shown[i].load(Ordering::Relaxed) == print {
                continue;
            }
            let old = layer.drawableSize();
            if old.width != size.width || old.height != size.height {
                layer.setDrawableSize(size);
            }
            if layer.presentsWithTransaction() != sync {
                layer.setPresentsWithTransaction(sync);
            }
            // Remembered only once shown: a frame that got no drawable is
            // drawn again next time even if nothing changed.
            let shown = if self.encode(layer, width, height, sync) {
                print
            } else {
                0
            };
            surface.shown[i].store(shown, Ordering::Relaxed);
        }
        CATransaction::commit();
    }

    /// Draws the built instances into the layer's next drawable; false
    /// when nothing was shown.
    fn encode(&self, layer: &CAMetalLayer, width: usize, height: usize, sync: bool) -> bool {
        let Some(drawable) = layer.nextDrawable() else {
            return false;
        };
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 always exists.
        let target = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        target.setTexture(Some(&drawable.texture()));
        target.setLoadAction(MTLLoadAction::Clear);
        target.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 0.0,
        });
        target.setStoreAction(MTLStoreAction::Store);
        let Some(commands) = self.queue.commandBuffer() else {
            return false;
        };
        let Some(encoder) = commands.renderCommandEncoderWithDescriptor(&pass) else {
            return false;
        };
        encoder.setRenderPipelineState(&self.pipeline);
        if !self.insts.is_empty() {
            let len = std::mem::size_of_val(self.insts.as_slice());
            let ptr = NonNull::new(self.insts.as_ptr() as *mut c_void).expect("non-null");
            // SAFETY: `len` bytes at `ptr` are the instances; Metal copies them.
            let buffer = unsafe {
                self.device.newBufferWithBytes_length_options(
                    ptr,
                    len,
                    MTLResourceOptions::StorageModeShared,
                )
            };
            if let Some(buffer) = buffer {
                let view = [width as f32, height as f32];
                let view_ptr = NonNull::new(view.as_ptr() as *mut c_void).expect("non-null");
                // SAFETY: indexes match the shader; the buffer and textures
                // outlive the command buffer (it retains them).
                unsafe {
                    encoder.setVertexBytes_length_atIndex(view_ptr, 8, 1);
                    encoder.setFragmentTexture_atIndex(Some(&self.masks.texture), 0);
                    for call in &self.calls {
                        let pics = match call.texture.and_then(|id| self.big.get(&id)) {
                            Some((t, _)) => t,
                            None => &self.pics.texture,
                        };
                        encoder.setFragmentTexture_atIndex(Some(pics), 1);
                        encoder.setVertexBuffer_offset_atIndex(
                            Some(&buffer),
                            call.start * std::mem::size_of::<Inst>(),
                            0,
                        );
                        encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                            MTLPrimitiveType::TriangleStrip,
                            0,
                            4,
                            call.count,
                        );
                    }
                }
            }
        }
        encoder.endEncoding();
        if sync {
            // With presentsWithTransaction: wait until the GPU has the
            // work, then present inside the same transaction.
            commands.commit();
            commands.waitUntilScheduled();
            drawable.present();
        } else {
            commands.presentDrawable(ProtocolObject::from_ref(&*drawable));
            commands.commit();
        }
        true
    }
}

fn as_bytes(data: &[u32]) -> &[u8] {
    // SAFETY: u32 has no padding; the byte view covers the same memory.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::layout::Rect;
    use crate::engine::scene::{Frame, Mask, Pic};

    /// Waits until the render thread has nothing queued or drawing.
    fn settle(r: &Renderer) {
        for _ in 0..500 {
            let empty = r.mailbox.0.lock().unwrap().is_empty();
            if empty && r.gpu.try_lock().is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the render thread never finished");
    }

    #[test]
    fn the_render_thread_shows_the_newest_frame() {
        let Ok(r) = Renderer::new() else {
            return; // No GPU here.
        };
        assert!(r.threaded || std::env::var("RING_RENDER_THREAD").is_ok());
        let root = CALayer::new();
        root.setBounds(objc2_core_foundation::CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(64.0, 32.0),
        ));
        let surface = r.lock().surface_on(root);
        let scene = |color: u32| {
            let mut s = Scene::default();
            s.width = 64;
            s.height = 32;
            s.prims.push(Prim::Rect {
                x: 0,
                y: 0,
                w: 64,
                h: 32,
                color,
                alpha: 255,
            });
            s
        };
        // Handed over, then drawn on the thread.
        r.render(&surface, &scene(0xff0000), &[], 1.0, false);
        settle(&r);
        let first = surface.0.shown[0].load(Ordering::Relaxed);
        assert_ne!(first, 0, "the thread drew the frame");
        // Several frames queued: only the newest counts.
        for c in [1, 2, 3] {
            r.render(&surface, &scene(c), &[], 1.0, false);
        }
        settle(&r);
        let newest = surface.0.shown[0].load(Ordering::Relaxed);
        r.lock().build_layer(&scene(3).prims, &[], 1.0);
        assert_eq!(newest, r.lock().fingerprint(64, 32));
        // A resize frame drawn here drops an older queued one.
        r.render(&surface, &scene(4), &[], 1.0, false);
        r.render(&surface, &scene(5), &[], 1.0, true);
        settle(&r);
        r.lock().build_layer(&scene(5).prims, &[], 1.0);
        let want = r.lock().fingerprint(64, 32);
        assert_eq!(surface.0.shown[0].load(Ordering::Relaxed), want);
    }

    #[test]
    fn instances_match_the_shader_layout() {
        assert_eq!(std::mem::size_of::<Inst>(), 32);
    }

    #[test]
    fn builds_instances_and_splits_calls_by_texture() {
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("no Metal device: skipped");
            return;
        };
        let mut scene = Scene::default();
        scene.reset(100, 50);
        let all = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 50,
        };
        let mut f = Frame::scene(&mut scene);
        f.fill(all, 0, 0, 100, 50, 0x101010);
        let m = Mask::new(2, 2, vec![255; 4]);
        f.mask(all, &m, 3, 4, 0xff0000);
        let small = Pic::new(2, 2, vec![0xff00_00ff; 4]);
        let big = Pic::new(600, 2, vec![0xff00_ff00; 1200]);
        f.pic(all, &small, (0, 0, 2, 2), 0, 0);
        f.pic(all, &big, (0, 0, 600, 2), 10, 10);
        f.pic(all, &small, (0, 0, 2, 2), 0, 0);
        assert!(gpu.build(&scene.prims, &[0x101010], 0.5, true));
        assert_eq!(gpu.insts.len(), 5);
        assert_eq!(
            gpu.insts[0].color >> 24,
            128,
            "the background is see-through"
        );
        assert_eq!(gpu.insts[1].kind, 1);
        assert_eq!((gpu.insts[1].size[0], gpu.insts[1].pos[1]), (2.0, 4.0));
        assert_eq!(gpu.insts[3].size, [90.0, 2.0], "cut to the frame");
        // Atlas, big texture, atlas again: three calls in order.
        let calls: Vec<(usize, usize, bool)> = gpu
            .calls
            .iter()
            .map(|c| (c.start, c.count, c.texture.is_some()))
            .collect();
        assert_eq!(calls, [(0, 3, false), (3, 1, true), (4, 1, false)]);
    }

    #[test]
    fn an_unchanged_layer_has_the_same_fingerprint() {
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("no Metal device: skipped");
            return;
        };
        let all = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 50,
        };
        let m = Mask::new(2, 2, vec![255; 4]);
        let pic = Pic::new(2, 2, vec![0xff00_00ff; 4]);
        let scene_with = |color: u32| {
            let mut scene = Scene::default();
            scene.reset(100, 50);
            let mut f = Frame::scene(&mut scene);
            f.fill(all, 0, 0, 100, 50, 0x101010);
            f.mask(all, &m, 3, 4, color);
            f.pic(all, &pic, (0, 0, 2, 2), 0, 0);
            scene
        };
        let mut print = |scene: &Scene, w: usize, h: usize| {
            gpu.build_layer(&scene.prims, &[0x101010], 1.0);
            gpu.fingerprint(w, h)
        };
        let a = print(&scene_with(0xff0000), 100, 50);
        // The same frame again (a new Scene, same content): skipped.
        assert_eq!(a, print(&scene_with(0xff0000), 100, 50));
        // A changed color, or another size: drawn.
        assert_ne!(a, print(&scene_with(0x00ff00), 100, 50));
        assert_ne!(a, print(&scene_with(0xff0000), 101, 50));
        // An empty layer is not the same as a drawn one.
        assert_ne!(a, print(&Scene::default(), 100, 50));
    }

    #[test]
    fn a_full_atlas_changes_every_fingerprint() {
        let Ok(mut gpu) = Gpu::new() else {
            eprintln!("no Metal device: skipped");
            return;
        };
        let all = Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 50,
        };
        let small = Mask::new(2, 2, vec![255; 4]);
        let mut scene = Scene::default();
        scene.reset(100, 50);
        Frame::scene(&mut scene).mask(all, &small, 0, 0, 0xffffff);
        gpu.build_layer(&scene.prims, &[0], 1.0);
        let before = gpu.fingerprint(100, 50);
        // Two masks as big as the atlas: the second can't fit, the atlas
        // is emptied (its slots then hold other masks).
        let huge = |v: u8| Mask::new(ATLAS_SIZE, ATLAS_SIZE, vec![v; ATLAS_SIZE * ATLAS_SIZE]);
        let (h1, h2) = (huge(1), huge(2));
        let mut full = Scene::default();
        full.reset(100, 50);
        let mut f = Frame::scene(&mut full);
        f.mask(all, &h1, 0, 0, 0xffffff);
        f.mask(all, &h2, 0, 0, 0xffffff);
        let generation = gpu.atlas_gen;
        gpu.build_layer(&full.prims, &[0], 1.0);
        assert_eq!(gpu.atlas_gen, generation + 1);
        // The small mask's layer, unchanged itself, must be drawn again.
        gpu.build_layer(&scene.prims, &[0], 1.0);
        assert_ne!(before, gpu.fingerprint(100, 50));
    }

    #[test]
    fn atlas_packs_shelves_and_fills_up() {
        let Ok(gpu) = Gpu::new() else {
            return;
        };
        let mut a = Atlas::new(&gpu.device, MTLPixelFormat::R8Unorm, 1).unwrap();
        let px = vec![1u8; 20 * 40];
        assert_eq!(a.place(1, 20, 40, &px), Some((0, 0)));
        assert_eq!(a.place(2, 20, 40, &px), Some((20, 0)), "same shelf");
        assert_eq!(a.place(1, 20, 40, &px), Some((0, 0)), "known id");
        assert_eq!(
            a.place(3, 10, 10, &px),
            Some((0, 40)),
            "a short one: new shelf"
        );
        let mut n = 4;
        while a.place(n, 20, 40, &px).is_some() {
            n += 1;
        }
        assert!(n > 4000, "about {} glyphs fit", n);
        a.clear();
        assert_eq!(a.place(99, 20, 40, &px), Some((0, 0)));
    }
}
