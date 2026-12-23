//! GPU rendering with wgpu (Vulkan, OpenGL, DX12, Metal): the renderer on
//! Linux, and on macOS with `RING_RENDERER=wgpu` (for testing; Metal stays
//! the default there because of Liquid Glass).
//!
//! It draws the same `Scene` as `metal.rs`, the same way: every prim is one
//! instance of a quad, the fragment shader reads texels 1:1 from two atlases
//! (glyph masks in R8, small pictures in BGRA8; big pictures get their own
//! texture), blending is premultiplied "over".
//!
//! Drawing runs on its own thread, like Ghostty's renderer thread: the
//! main thread hands over each window's finished scene and goes back to
//! input and PTY output at once; waiting for the GPU and for vsync happens
//! on the render thread. Each window has a one-frame mailbox: a newer frame
//! replaces one not drawn yet, so a slow GPU drops frames instead of
//! falling behind.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use winit::window::Window;

use crate::engine::scene::{Prim, Scene};

const SHADER: &str = r#"
struct View {
    size: vec2<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var masks: texture_2d<f32>;
@group(0) @binding(2) var pics: texture_2d<f32>;

struct Inst {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) src: vec2<u32>,
    @location(3) kind: u32,
    @location(4) color: u32,
};

struct VOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) origin: vec2<f32>,
    @location(1) @interpolate(flat) src: vec2<u32>,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(flat) color: vec4<f32>,
};

@vertex
fn vmain(@builtin(vertex_index) vid: u32, i: Inst) -> VOut {
    let corner = vec2<f32>(f32(vid & 1u), f32(vid >> 1u));
    let p = i.pos + corner * i.size;
    var o: VOut;
    o.position = vec4<f32>(p.x / view.size.x * 2.0 - 1.0, 1.0 - p.y / view.size.y * 2.0, 0.0, 1.0);
    o.origin = i.pos;
    o.src = i.src;
    o.kind = i.kind;
    o.color = vec4<f32>(
        f32((i.color >> 16u) & 0xffu),
        f32((i.color >> 8u) & 0xffu),
        f32(i.color & 0xffu),
        f32(i.color >> 24u)
    ) / 255.0;
    return o;
}

@fragment
fn fmain(in: VOut) -> @location(0) vec4<f32> {
    if (in.kind == 0u) {
        return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    }
    let t = vec2<i32>(in.src) + vec2<i32>(in.position.xy - in.origin);
    if (in.kind == 1u) {
        let a = textureLoad(masks, t, 0).r * in.color.a;
        return vec4<f32>(in.color.rgb * a, a);
    }
    // Premultiplied: a fading picture scales every channel.
    return textureLoad(pics, t, 0) * in.color.a;
}
"#;

/// One quad (the vertex attributes above: 32 bytes).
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
#[derive(Debug, PartialEq)]
struct Call {
    start: usize,
    count: usize,
    texture: Option<u64>,
}

const ATLAS_PIC_MAX: usize = 512;
const ATLAS_SIZE: usize = 2048;
const BIG_KEEP_FRAMES: u64 = 240;
const BIG_PIXELS: usize = 64 * 1024 * 1024;

/// Shelf packing (as in `metal.rs`); slots keyed by mask/picture id.
struct Shelves {
    size: usize,
    shelves: Vec<(usize, usize, usize)>,
    bottom: usize,
    slots: HashMap<u64, (u32, u32)>,
}

impl Shelves {
    fn new(size: usize) -> Shelves {
        Shelves {
            size,
            shelves: Vec::new(),
            bottom: 0,
            slots: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.shelves.clear();
        self.bottom = 0;
        self.slots.clear();
    }

    fn alloc(&mut self, w: usize, h: usize) -> Option<(usize, usize)> {
        if w > self.size || h > self.size {
            return None;
        }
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

struct Atlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bytes_per_px: usize,
    shelves: Shelves,
}

fn new_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    w: usize,
    h: usize,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ring"),
        size: wgpu::Extent3d {
            width: w.max(1) as u32,
            height: h.max(1) as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn upload(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    (x, y): (usize, usize),
    (w, h): (usize, usize),
    bytes: &[u8],
    bpp: usize,
) {
    if w == 0 || h == 0 {
        return;
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: x as u32,
                y: y as u32,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        &bytes[..w * h * bpp],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((w * bpp) as u32),
            rows_per_image: Some(h as u32),
        },
        wgpu::Extent3d {
            width: w as u32,
            height: h as u32,
            depth_or_array_layers: 1,
        },
    );
}

impl Atlas {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, bytes_per_px: usize) -> Atlas {
        let (texture, view) = new_texture(device, format, ATLAS_SIZE, ATLAS_SIZE);
        Atlas {
            texture,
            view,
            bytes_per_px,
            shelves: Shelves::new(ATLAS_SIZE),
        }
    }

    fn place(
        &mut self,
        queue: &wgpu::Queue,
        id: u64,
        w: usize,
        h: usize,
        bytes: &[u8],
    ) -> Option<(u32, u32)> {
        if let Some(&at) = self.shelves.slots.get(&id) {
            return Some(at);
        }
        let (x, y) = self.shelves.alloc(w, h)?;
        upload(
            queue,
            &self.texture,
            (x, y),
            (w, h),
            bytes,
            self.bytes_per_px,
        );
        let at = (x as u32, y as u32);
        self.shelves.slots.insert(id, at);
        Some(at)
    }
}

fn as_bytes(data: &[u32]) -> &[u8] {
    // SAFETY: u32 has no padding; the byte view covers the same memory.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

fn inst_bytes(insts: &[Inst]) -> &[u8] {
    // SAFETY: Inst is repr(C) plain data without padding (32 bytes).
    unsafe { std::slice::from_raw_parts(insts.as_ptr().cast::<u8>(), std::mem::size_of_val(insts)) }
}

/// One frame for one window.
struct Job {
    scene: Scene,
    backgrounds: Vec<u32>,
    opacity: f32,
}

/// What the main thread hands to the render thread.
#[derive(Default)]
struct Inbox {
    frames: HashMap<u64, Job>,
    added: Vec<(u64, wgpu::Surface<'static>)>,
    removed: Vec<(u64, mpsc::Sender<()>)>,
    quit: bool,
}

struct Mailbox {
    inbox: Mutex<Inbox>,
    wake: Condvar,
}

impl Mailbox {
    fn send(&self, f: impl FnOnce(&mut Inbox)) {
        let mut inbox = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut inbox);
        self.wake.notify_one();
    }
}

/// The renderer, owned by the main thread: it starts the render thread
/// and makes surfaces for windows.
pub struct Gpu {
    instance: wgpu::Instance,
    mailbox: Arc<Mailbox>,
    next_id: u64,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// A window's surface. Frames go to the render thread; dropping it waits
/// until the render thread has let go of the window's surface (it must
/// not outlive the window).
pub struct Surface {
    id: u64,
    mailbox: Arc<Mailbox>,
    /// The window stays alive at least as long as its surface.
    _window: Rc<Window>,
}

impl Surface {
    /// Hands `scene` over for drawing; a frame not drawn yet is replaced.
    pub fn render(&self, scene: Scene, backgrounds: &[u32], opacity: f32) {
        let job = Job {
            scene,
            backgrounds: backgrounds.to_vec(),
            opacity,
        };
        self.mailbox.send(|inbox| {
            inbox.frames.insert(self.id, job);
        });
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel();
        let id = self.id;
        self.mailbox.send(|inbox| {
            inbox.frames.remove(&id);
            inbox.removed.push((id, tx));
        });
        // The render thread may be inside a present for this window.
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

impl Gpu {
    /// A GPU adapter (any backend wgpu finds: Vulkan, GL, DX12, Metal) and
    /// the render thread. `display`: the event loop's display connection
    /// (Wayland/X11 GL needs it).
    pub fn new(display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>) -> Result<Gpu, String> {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_with_display_handle_from_env(display),
        );
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("wgpu: no GPU adapter ({e})"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ring"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("wgpu: no device ({e})"))?;
        if std::env::var_os("RING_FRAME_TIMES").is_some() {
            let info = adapter.get_info();
            eprintln!(
                "ring: wgpu {:?} on {} ({:?})",
                info.backend, info.name, info.device_type
            );
        }
        let mailbox = Arc::new(Mailbox {
            inbox: Mutex::new(Inbox::default()),
            wake: Condvar::new(),
        });
        let thread_box = mailbox.clone();
        let renderer = Renderer::new(adapter, device, queue);
        let thread = std::thread::Builder::new()
            .name("ring-render".into())
            .spawn(move || renderer.run(&thread_box))
            .map_err(|e| format!("wgpu: render thread: {e}"))?;
        Ok(Gpu {
            instance,
            mailbox,
            next_id: 0,
            thread: Some(thread),
        })
    }

    /// A surface for `window`.
    pub fn surface(&mut self, window: &Rc<Window>) -> Result<Surface, String> {
        // SAFETY: the window outlives the surface: `Surface` keeps an Rc
        // to it and, when dropped, waits for the render thread to drop
        // the wgpu surface first.
        let surface = unsafe {
            let target = wgpu::SurfaceTargetUnsafe::from_window(&**window)
                .map_err(|e| format!("wgpu: window handle: {e}"))?;
            self.instance.create_surface_unsafe(target)
        }
        .map_err(|e| format!("wgpu: surface: {e}"))?;
        self.next_id += 1;
        let id = self.next_id;
        self.mailbox.send(|inbox| inbox.added.push((id, surface)));
        Ok(Surface {
            id,
            mailbox: self.mailbox.clone(),
            _window: window.clone(),
        })
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.mailbox.send(|inbox| inbox.quit = true);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A window's surface on the render thread.
struct Target {
    surface: wgpu::Surface<'static>,
    /// (width, height, premultiplied) it is configured for.
    config: Option<(u32, u32, bool)>,
    /// The format views are made in (sRGB surfaces get a linear view, so
    /// colors are device RGB like the Metal and CPU renderers).
    view_format: wgpu::TextureFormat,
    /// What it shows now: an unchanged frame is not drawn again.
    shown: u64,
}

/// Lives on the render thread: the device and everything drawn with it.
struct Renderer {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    uniform: wgpu::Buffer,
    insts_buf: Option<wgpu::Buffer>,
    masks: Atlas,
    pics: Atlas,
    big: HashMap<u64, (wgpu::Texture, wgpu::TextureView, u64)>,
    frame_no: u64,
    atlas_gen: u64,
    insts: Vec<Inst>,
    calls: Vec<Call>,
}

impl Renderer {
    fn new(adapter: wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue) -> Renderer {
        device.on_uncaptured_error(Arc::new(|e| eprintln!("ring: wgpu: {e}")));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ring"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ring"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1),
                texture_entry(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ring"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ring view"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let masks = Atlas::new(&device, wgpu::TextureFormat::R8Unorm, 1);
        let pics = Atlas::new(&device, wgpu::TextureFormat::Bgra8Unorm, 4);
        Renderer {
            adapter,
            device,
            queue,
            pipelines: HashMap::new(),
            layout,
            pipeline_layout,
            shader,
            uniform,
            insts_buf: None,
            masks,
            pics,
            big: HashMap::new(),
            frame_no: 0,
            atlas_gen: 0,
            insts: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn pipeline(&mut self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let (device, shader, layout) = (&self.device, &self.shader, &self.pipeline_layout);
        self.pipelines.entry(format).or_insert_with(|| {
            const ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
                0 => Float32x2, 1 => Float32x2, 2 => Uint32x2, 3 => Uint32, 4 => Uint32
            ];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ring"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vmain"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Inst>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &ATTRS,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fmain"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        // Premultiplied "over".
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    fn run(mut self, mailbox: &Mailbox) {
        let mut targets: HashMap<u64, Target> = HashMap::new();
        loop {
            let work = {
                let mut inbox = mailbox.inbox.lock().unwrap_or_else(|e| e.into_inner());
                while inbox.frames.is_empty()
                    && inbox.added.is_empty()
                    && inbox.removed.is_empty()
                    && !inbox.quit
                {
                    inbox = mailbox.wake.wait(inbox).unwrap_or_else(|e| e.into_inner());
                }
                std::mem::take(&mut *inbox)
            };
            for (id, surface) in work.added {
                targets.insert(
                    id,
                    Target {
                        surface,
                        config: None,
                        view_format: wgpu::TextureFormat::Bgra8Unorm,
                        shown: 0,
                    },
                );
            }
            for (id, done) in work.removed {
                targets.remove(&id);
                let _ = done.send(());
            }
            if work.quit {
                return;
            }
            for (id, job) in work.frames {
                if let Some(t) = targets.get_mut(&id) {
                    self.draw(t, &job);
                }
            }
        }
    }

    /// Instances for every layer of the scene (no glass here: the layers
    /// are drawn in order into one target). False if an atlas filled up and
    /// was emptied (build again, if `retry`).
    fn build(&mut self, scene: &Scene, backgrounds: &[u32], opacity: f32, retry: bool) -> bool {
        self.insts.clear();
        self.calls.clear();
        let see_through = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
        let max_tex = self.device.limits().max_texture_dimension_2d as usize;
        let mut texture: Option<Option<u64>> = None;
        let mut start = 0;
        for prim in scene.prims.iter().chain(&scene.over).chain(&scene.top) {
            let inst = match prim {
                Prim::Rect {
                    x,
                    y,
                    w,
                    h,
                    color,
                    alpha,
                } => {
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
                    let Some((ax, ay)) =
                        self.masks
                            .place(&self.queue, mask.id, mask.w, mask.h, &mask.data)
                    else {
                        if retry {
                            self.masks.shelves.clear();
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
                        match self.pics.place(&self.queue, pic.id, pic.w, pic.h, bytes) {
                            Some(at) => (None, at),
                            None if retry => {
                                self.pics.shelves.clear();
                                return false;
                            }
                            None => continue,
                        }
                    } else {
                        if pic.w > max_tex || pic.h > max_tex {
                            continue;
                        }
                        let frame_no = self.frame_no;
                        let entry = self.big.entry(pic.id).or_insert_with(|| {
                            let (t, v) = new_texture(
                                &self.device,
                                wgpu::TextureFormat::Bgra8Unorm,
                                pic.w,
                                pic.h,
                            );
                            upload(&self.queue, &t, (0, 0), (pic.w, pic.h), bytes, 4);
                            (t, v, frame_no)
                        });
                        entry.2 = frame_no;
                        (Some(pic.id), (0, 0))
                    };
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

    fn fingerprint(&self, width: usize, height: usize, premultiplied: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (width, height, premultiplied, self.atlas_gen).hash(&mut h);
        inst_bytes(&self.insts).hash(&mut h);
        for c in &self.calls {
            (c.start, c.count, c.texture).hash(&mut h);
        }
        h.finish()
    }

    /// Configures `t` for this size and look; false when the surface can't
    /// be used with this adapter.
    fn configure(&mut self, t: &mut Target, width: u32, height: u32, see_through: bool) -> bool {
        let caps = t.surface.get_capabilities(&self.adapter);
        let premultiplied = see_through
            && caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied);
        if t.config == Some((width, height, premultiplied)) {
            return true;
        }
        let linear = [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ];
        let Some(&format) = caps
            .formats
            .iter()
            .find(|f| linear.contains(f))
            .or(caps.formats.first())
        else {
            eprintln!("ring: wgpu: the window's surface has no formats");
            return false;
        };
        let view_format = format.remove_srgb_suffix();
        let alpha_mode = if premultiplied {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        t.surface.configure(
            &self.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width,
                height,
                present_mode: wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: 2,
                alpha_mode,
                color_space: wgpu::SurfaceColorSpace::Auto,
                view_formats: if view_format != format {
                    vec![view_format]
                } else {
                    vec![]
                },
            },
        );
        t.view_format = view_format;
        t.config = Some((width, height, premultiplied));
        t.shown = 0;
        true
    }

    fn draw(&mut self, t: &mut Target, job: &Job) {
        let (width, height) = (job.scene.width, job.scene.height);
        if width == 0 || height == 0 {
            return;
        }
        self.frame_no += 1;
        let frame_no = self.frame_no;
        self.big
            .retain(|_, (_, _, used)| used.saturating_add(BIG_KEEP_FRAMES) >= frame_no);
        let size = |t: &wgpu::Texture| t.width() as usize * t.height() as usize;
        if self.big.values().map(|(t, _, _)| size(t)).sum::<usize>() > BIG_PIXELS {
            self.big.retain(|_, (_, _, used)| *used + 8 >= frame_no);
        }
        let max = self.device.limits().max_texture_dimension_2d;
        let (w, h) = ((width as u32).min(max), (height as u32).min(max));
        if !self.configure(t, w, h, job.opacity < 1.0) {
            return;
        }
        if !self.build(&job.scene, &job.backgrounds, job.opacity, true) {
            self.atlas_gen += 1;
            self.build(&job.scene, &job.backgrounds, job.opacity, false);
        }
        let premultiplied = t.config.is_some_and(|c| c.2);
        let print = self.fingerprint(width, height, premultiplied);
        if t.shown == print {
            return;
        }
        let frame = match t.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                // Configure again next frame.
                t.config = None;
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(t.view_format),
            ..Default::default()
        });
        let view_size = [width as f32, height as f32, 0.0, 0.0];
        let mut uniform = [0u8; 16];
        for (i, v) in view_size.iter().enumerate() {
            uniform[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
        }
        self.queue.write_buffer(&self.uniform, 0, &uniform);
        let bytes = inst_bytes(&self.insts);
        if !bytes.is_empty() {
            let need = bytes.len() as u64;
            if self.insts_buf.as_ref().is_none_or(|b| b.size() < need) {
                self.insts_buf = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("ring insts"),
                    size: need.next_power_of_two().max(4096),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            if let Some(b) = &self.insts_buf {
                self.queue.write_buffer(b, 0, bytes);
            }
        }
        let groups: Vec<wgpu::BindGroup> = self
            .calls
            .iter()
            .map(|c| {
                let pics = match c.texture.and_then(|id| self.big.get(&id)) {
                    Some((_, v, _)) => v,
                    None => &self.pics.view,
                };
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("ring"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&self.masks.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(pics),
                        },
                    ],
                })
            })
            .collect();
        let pipeline = self.pipeline(t.view_format).clone();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("ring"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ring"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buf) = &self.insts_buf
                && !self.insts.is_empty()
            {
                pass.set_pipeline(&pipeline);
                pass.set_vertex_buffer(0, buf.slice(..));
                for (call, group) in self.calls.iter().zip(&groups) {
                    pass.set_bind_group(0, group, &[]);
                    pass.draw(0..4, call.start as u32..(call.start + call.count) as u32);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        t.shown = print;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instances_match_the_vertex_layout() {
        assert_eq!(std::mem::size_of::<Inst>(), 32);
    }

    #[test]
    fn shelves_pack_and_fill_up() {
        let mut a = Shelves::new(ATLAS_SIZE);
        assert_eq!(a.alloc(20, 40), Some((0, 0)));
        assert_eq!(a.alloc(20, 40), Some((20, 0)), "same shelf");
        assert_eq!(a.alloc(10, 10), Some((0, 40)), "a short one: new shelf");
        assert_eq!(a.alloc(ATLAS_SIZE + 1, 1), None);
        let mut n = 3;
        while a.alloc(20, 40).is_some() {
            n += 1;
        }
        assert!(n > 4000, "about {n} glyphs fit");
    }

    #[test]
    fn the_shader_compiles() {
        let module = naga::front::wgsl::parse_str(SHADER).expect("WGSL parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("WGSL validates");
    }
}
