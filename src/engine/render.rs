//! Renderer: draws a terminal pane (and the interface's text) into a
//! `Frame`, using glyphs rasterized by fontdue. The frame either writes
//! pixels (CPU) or records a scene for the GPU (`scene.rs`).

use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

use fontdue::{Font, FontSettings, Metrics};

use super::emoji;
use super::fonts::{self, FontData};
use super::grapheme;
use super::graphics;
use super::grid::{Cell, Color, CursorShape, Point, Row, Term, flags};
use super::layout::Rect;
use super::scene::{Drawn, Mask, Pic};
pub use super::scene::{Frame, blend};
use super::search::{self, Span};
use crate::config::Theme;

/// Pixels of images kept ready to draw (256 MB); above it only those in
/// use stay.
const IMAGE_CACHE_PIXELS: usize = 64 * 1024 * 1024;

/// Tried in order for characters the main font doesn't have; anything
/// else comes from macOS's font cascade (`emoji::rasterize_fallback`).
/// No Arial Unicode here: fontdue parses every outline of a font up front,
/// and its ~50k glyphs took ~400 MB per window.
#[cfg(target_os = "macos")]
const FALLBACK_FONTS: &[&str] = &[
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Apple Symbols.ttf",
];
/// DejaVu Sans Mono where Debian/Ubuntu, Fedora and Arch put it (box
/// drawing, arrows, Cyrillic, Greek); the rest comes from fontconfig.
#[cfg(not(target_os = "macos"))]
const FALLBACK_FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
];

thread_local! {
    /// Parsed fonts shared by every window's renderer (fontdue keeps each
    /// glyph's outline, so one parse per font, not per window).
    static FONTS: std::cell::RefCell<HashMap<(String, u32), Rc<Font>>> =
        std::cell::RefCell::new(HashMap::new());
}

thread_local! {
    /// Shaping faces (rustybuzz) by font content, parsed once: parsing a
    /// face's GSUB tables took most of a frame's CPU when rows changed
    /// every frame (an agent's spinner). The font bytes are kept for the
    /// life of the process (a font is loaded a few times at most).
    static SHAPERS: std::cell::RefCell<HashMap<(u64, usize, u32), Rc<Shaper>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// A font ready for shaping: its face and a plan for left-to-right Latin
/// text (ASCII runs only), both made once.
struct Shaper {
    face: rustybuzz::Face<'static>,
    plan: rustybuzz::ShapePlan,
}

/// The shaper for `data`, made the first time.
fn shared_shaper(data: &fonts::FontData) -> Option<Rc<Shaper>> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.bytes.hash(&mut h);
    let key = (h.finish(), data.bytes.len(), data.index);
    if let Some(f) = SHAPERS.with(|m| m.borrow().get(&key).cloned()) {
        return Some(f);
    }
    let bytes: &'static [u8] = Box::leak(data.bytes.clone().into_boxed_slice());
    let face = rustybuzz::Face::from_slice(bytes, data.index)?;
    let plan = rustybuzz::ShapePlan::new(
        &face,
        rustybuzz::Direction::LeftToRight,
        Some(rustybuzz::script::LATIN),
        None,
        &[],
    );
    let face = Rc::new(Shaper { face, plan });
    SHAPERS.with(|m| m.borrow_mut().insert(key, face.clone()));
    Some(face)
}

/// The parsed font for `key`, made by `make` the first time.
fn shared_font(
    key: (String, u32),
    make: impl FnOnce() -> Result<Font, String>,
) -> Result<Rc<Font>, String> {
    if let Some(f) = FONTS.with(|m| m.borrow().get(&key).cloned()) {
        return Ok(f);
    }
    let f = Rc::new(make()?);
    FONTS.with(|m| m.borrow_mut().insert(key, f.clone()));
    Ok(f)
}

struct Glyph {
    metrics: Metrics,
    mask: Arc<Mask>,
}

impl Glyph {
    fn new(metrics: Metrics, bitmap: Vec<u8>) -> Glyph {
        Glyph {
            mask: Mask::new(metrics.width, metrics.height, bitmap),
            metrics,
        }
    }
}

/// A change to the cell size: points or percent of the font's own size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CellAdjust {
    #[default]
    None,
    Points(f32),
    Percent(f32),
}

impl CellAdjust {
    /// "", "2", "-1.5", "10%". Err for anything else.
    pub fn parse(s: &str) -> Result<CellAdjust, String> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(CellAdjust::None);
        }
        let bad = || format!("{s:?}: use points (\"2\") or percent (\"10%\")");
        match s.strip_suffix('%') {
            Some(p) => p.trim().parse().map(CellAdjust::Percent).map_err(|_| bad()),
            None => s.parse().map(CellAdjust::Points).map_err(|_| bad()),
        }
    }

    /// The adjusted size in pixels; never below half the natural size.
    fn apply(self, natural: f32, scale: f32) -> f32 {
        let v = match self {
            CellAdjust::None => natural,
            CellAdjust::Points(p) => natural + p * scale,
            CellAdjust::Percent(p) => natural * (1.0 + p / 100.0),
        };
        v.max(natural / 2.0)
    }
}

/// What to draw in a cell after ligature shaping.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CellGlyph {
    /// The character's own glyph.
    Normal,
    /// A different glyph from shaping (part of a ligature).
    Glyph(u16),
    /// Covered by a ligature glyph drawn from another cell.
    Hidden,
}

/// Draws an alpha glyph onto the frame in color `fg`.
fn blit(
    frame: &mut Frame,
    clip: Rect,
    glyph: &Glyph,
    baseline: i32,
    left: usize,
    top: usize,
    fg: u32,
) {
    let m = glyph.metrics;
    let gx = left as i32 + m.xmin;
    // fontdue: ymin is the bitmap's bottom edge relative to the baseline.
    let gy = top as i32 + baseline - m.height as i32 - m.ymin;
    frame.mask(clip, &glyph.mask, gx as isize, gy as isize, fg);
}

pub struct Renderer {
    /// Main font first, then fallbacks.
    fonts: Vec<Rc<Font>>,
    /// The family's real bold / italic faces, if it has them.
    bold: Option<Rc<Font>>,
    italic: Option<Rc<Font>>,
    bold_italic: Option<Rc<Font>>,
    /// Font size in points (logical pixels), before scaling.
    font_size: f32,
    padding: f32,
    scale: f32,
    pub cell_w: usize,
    pub cell_h: usize,
    /// The interface's cell (`fonts::reference_cell`): like the terminal's,
    /// but the same for every font family.
    pub ui_w: usize,
    /// Ringmaster's own screens are drawn as interface, their text this
    /// many times the interface's (None: as terminals; appview.rs).
    pub app_zoom: Option<f64>,
    pub ui_h: usize,
    /// Interface text's baseline in its cell (the reference font's).
    ui_baseline: usize,
    /// adjust_cell_width / adjust_cell_height.
    adjust: (CellAdjust, CellAdjust),
    baseline: usize,
    /// Key: character and style (`flags::BOLD | flags::ITALIC` bits).
    cache: HashMap<(char, u8), Glyph>,
    /// Shaped glyphs by (glyph id, style), for ligatures.
    id_cache: HashMap<(u16, u8), Glyph>,
    /// Font bytes per style (regular, bold, italic, bold italic) for
    /// shaping; None where the family has no real face.
    shape_data: [Option<Rc<Shaper>>; 4],
    /// Ligature shaping per row content.
    shape_cache: HashMap<u64, Rc<Vec<CellGlyph>>>,
    /// Color emoji (loaded on first use) and drawn emoji by (char, width).
    emoji: Option<emoji::Emoji>,
    emoji_cache: HashMap<(char, usize), Option<Arc<Pic>>>,
    /// Emoji sequences drawn by (text, width).
    cluster_cache: HashMap<(String, usize), Option<Arc<Pic>>>,
    /// Kitty images cut and scaled for a placement, with the tick they
    /// were last drawn at (`image_tick`, one per `draw_images` call).
    image_cache: HashMap<ImageKey, (Arc<Pic>, u64)>,
    image_tick: u64,
    /// A few visible text panes, not scrollback or pixels. Chrome/spinner
    /// redraws compare cells then append these primitives without shaping
    /// or visiting each glyph again. Images take the normal drawing path.
    terminal_cache: Vec<TerminalDrawing>,
}

struct TerminalDrawing {
    area: Rect,
    size: (usize, usize),
    layer: u8,
    style: TerminalStyle,
    cells: Vec<Vec<Cell>>,
    drawing: Drawn,
}

#[derive(PartialEq)]
struct TerminalStyle {
    theme: Theme,
    cols: usize,
    top: usize,
    cursor: Option<(usize, usize)>,
    shape: CursorShape,
    focused: bool,
    opacity: f32,
    bold_is_bright: bool,
    selection: Option<(Point, Point, bool)>,
    matches: Vec<Span>,
    current_match: Option<Span>,
    link: Option<Span>,
    cursor_blink_off: bool,
    ligatures: bool,
}

impl TerminalStyle {
    fn of(term: &Term, opts: &DrawOptions) -> Self {
        Self {
            theme: opts.theme.clone(),
            cols: term.cols(),
            top: term.view_to_line(0),
            cursor: term.cursor_on_screen(),
            shape: term.cursor_shape.unwrap_or(opts.cursor_shape),
            focused: opts.focused,
            opacity: opts.opacity,
            bold_is_bright: opts.bold_is_bright,
            selection: term.selection.map(|s| (s.anchor, s.head, s.block)),
            matches: opts.matches.to_vec(),
            current_match: opts.current_match,
            link: opts.link,
            cursor_blink_off: opts.cursor_blink_off,
            ligatures: opts.ligatures,
        }
    }
}

/// (image, serial, frame, source rect, width, height).
type ImageKey = (u32, u64, usize, (usize, usize, usize, usize), usize, usize);

/// Where kitty images go relative to cell colors and text (`z`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Layer {
    /// z < -1073741824: under cell background colors too.
    UnderColors,
    /// z < 0: over cell colors, under text.
    UnderText,
    /// z >= 0: over text.
    OverText,
}

impl Layer {
    fn of(z: i32) -> Layer {
        if z < graphics::BELOW_BACKGROUND {
            Layer::UnderColors
        } else if z < 0 {
            Layer::UnderText
        } else {
            Layer::OverText
        }
    }
}

pub struct DrawOptions<'a> {
    pub theme: &'a Theme,
    pub cursor_shape: CursorShape,
    /// This pane has keyboard focus (and the window is focused).
    pub focused: bool,
    /// 1.0 = normal; lower values fade the pane toward the background
    /// (Ghostty's unfocused-split-opacity).
    pub opacity: f32,
    pub bold_is_bright: bool,
    /// Search matches (sorted) and the selected one.
    pub matches: &'a [Span],
    pub current_match: Option<Span>,
    /// Link under the mouse while Cmd is held: drawn underlined.
    pub link: Option<Span>,
    /// Blinking cursor in its "off" phase: don't draw it.
    pub cursor_blink_off: bool,
    /// Draw programming ligatures (`->`, `!=`...) where the font has them.
    pub ligatures: bool,
}

fn to_font(data: &FontData, what: &str) -> Result<Font, String> {
    Font::from_bytes(
        data.bytes.as_slice(),
        FontSettings {
            collection_index: data.index,
            ..FontSettings::default()
        },
    )
    .map_err(|e| format!("{what}: {e}"))
}

fn load_file(path: &str) -> Option<Rc<Font>> {
    shared_font((path.to_string(), 0), || {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        Font::from_bytes(bytes, FontSettings::default()).map_err(|e| e.to_string())
    })
    .ok()
}

impl Renderer {
    /// `family` is a font family name ("JetBrains Mono", "Menlo") or a path.
    pub fn new(family: &str, font_size: f32, padding: f32, scale: f32) -> Result<Renderer, String> {
        let resolved = fonts::resolve(family).or_else(|e| {
            eprintln!("ring: font: {e}; using {}", fonts::DEFAULT_FAMILY);
            fonts::resolve(fonts::DEFAULT_FAMILY)
        })?;
        // Keyed by family and face (the same name resolves to the same file).
        let load = |tag: &str, b: &FontData| {
            let key = (format!("{}\u{0}{tag}", resolved.name), b.index);
            shared_font(key, || to_font(b, &resolved.name))
        };
        let main = load("regular", &resolved.regular)?;
        let face = |tag: &str, f: &Option<FontData>| f.as_ref().and_then(|b| load(tag, b).ok());
        let bold = face("bold", &resolved.bold);
        let italic = face("italic", &resolved.italic);
        let bold_italic = face("bold_italic", &resolved.bold_italic);
        let mut fonts = vec![main];
        fonts.extend(FALLBACK_FONTS.iter().filter_map(|p| load_file(p)));
        let mut r = Renderer {
            fonts,
            bold,
            italic,
            bold_italic,
            font_size,
            padding,
            scale,
            cell_w: 1,
            cell_h: 1,
            ui_w: 1,
            app_zoom: None,
            ui_h: 1,
            ui_baseline: 1,
            baseline: 1,
            cache: HashMap::new(),
            id_cache: HashMap::new(),
            shape_data: [
                shared_shaper(&resolved.regular),
                resolved.bold.as_ref().and_then(shared_shaper),
                resolved.italic.as_ref().and_then(shared_shaper),
                resolved.bold_italic.as_ref().and_then(shared_shaper),
            ],
            shape_cache: HashMap::new(),
            adjust: Default::default(),
            emoji: None,
            emoji_cache: HashMap::new(),
            image_cache: HashMap::new(),
            image_tick: 0,
            terminal_cache: Vec::new(),
            cluster_cache: HashMap::new(),
        };
        r.update_metrics();
        Ok(r)
    }

    fn px(&self) -> f32 {
        self.font_size * self.scale
    }

    fn update_metrics(&mut self) {
        let px = self.px();
        let font = &self.fonts[0];
        let natural_w = font.metrics('M', px).advance_width;
        let (ascent, descent, gap) = font
            .horizontal_line_metrics(px)
            .map(|m| (m.ascent, m.descent, m.line_gap))
            .unwrap_or((px * 0.8, -px * 0.2, 0.0));
        let natural_h = ascent - descent + gap;
        let (aw, ah) = self.adjust;
        self.cell_w = aw.apply(natural_w, self.scale).round().max(1.0) as usize;
        self.cell_h = ah.apply(natural_h, self.scale).ceil().max(1.0) as usize;
        let (uw, uh, ua) = crate::engine::fonts::reference_cell(px);
        self.ui_w = uw.round().max(1.0) as usize;
        self.ui_h = uh.ceil().max(1.0) as usize;
        self.ui_baseline = (ua + (self.ui_h as f32 - uh) / 2.0).ceil().max(1.0) as usize;
        // Extra height is split above and below the text.
        let extra = self.cell_h as f32 - natural_h;
        self.baseline = (ascent + gap / 2.0 + extra / 2.0).ceil().max(1.0) as usize;
        self.terminal_cache.clear();
        self.cache.clear();
        self.id_cache.clear();
        self.emoji_cache.clear();
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Pixels from a cell's top to the text baseline.
    #[cfg(test)]
    pub fn baseline_px(&self) -> usize {
        self.baseline
    }

    /// Where interface text sits in an interface cell: the same for every
    /// terminal font.
    pub fn ui_baseline_px(&self) -> usize {
        self.ui_baseline
    }

    pub fn set_font_size(&mut self, size: f32) {
        self.font_size = size.clamp(6.0, 72.0);
        self.update_metrics();
    }

    pub fn set_cell_adjust(&mut self, width: CellAdjust, height: CellAdjust) {
        self.adjust = (width, height);
        self.update_metrics();
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.update_metrics();
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn padding_px(&self) -> usize {
        (self.padding * self.scale).round() as usize
    }

    /// The interface font's size in pixels: a bit under the terminal's
    /// (13 pt next to a 14 pt terminal font), like a native sidebar.
    pub fn ui_px(&self) -> f64 {
        (self.font_size as f64 * 0.93).clamp(11.0, 22.0) * self.scale as f64
    }

    /// How a terminal that is drawn as interface lies in its pane, and its
    /// text size; None: one that is drawn as a terminal.
    pub fn app_metrics(&self, term: &Term) -> Option<(crate::appview::Metrics, f64)> {
        let zoom = self
            .app_zoom
            .filter(|_| term.app_screen && term.alt_active())?;
        let px = self.ui_px() * zoom;
        Some(crate::appview::metrics(px, self.scale as f64))
    }

    /// The cell of a pane in pixels and the space around its cells.
    pub fn cell_of(&self, term: &Term) -> (usize, usize, usize) {
        match self.app_metrics(term) {
            Some((m, _)) => (m.cw, m.ch, m.pad),
            None => (self.cell_w, self.cell_h, self.padding_px()),
        }
    }

    /// `grid_size` for what this terminal shows now.
    pub fn grid_of(&self, term: &Term, width: usize, height: usize) -> (usize, usize) {
        match self.app_metrics(term) {
            Some((m, _)) => m.grid(width, height),
            None => self.grid_size(width, height),
        }
    }

    /// How many columns and rows fit in an area of this pixel size.
    pub fn grid_size(&self, width: usize, height: usize) -> (usize, usize) {
        let pad = self.padding_px() * 2;
        let cols = width.saturating_sub(pad) / self.cell_w;
        let rows = height.saturating_sub(pad) / self.cell_h;
        (cols.max(1), rows.max(1))
    }

    /// Pixel position relative to the pane -> (column, view row), clamped.
    pub fn cell_at(&self, x: f64, y: f64, cols: usize, rows: usize) -> (usize, usize) {
        let pad = self.padding_px() as f64;
        let col = ((x - pad) / self.cell_w as f64).max(0.0) as usize;
        let row = ((y - pad) / self.cell_h as f64).max(0.0) as usize;
        (col.min(cols - 1), row.min(rows - 1))
    }

    fn glyph(&mut self, c: char, style: u8) -> &Glyph {
        let px = self.px();
        let fonts = &self.fonts;
        let bold = style & flags::BOLD != 0;
        let italic = style & flags::ITALIC != 0;
        fn has(f: &Option<Rc<Font>>, c: char) -> Option<&Font> {
            f.as_deref().filter(|f| f.has_glyph(c))
        }
        // The closest real face: (font, is really bold, is really italic).
        let face = match (bold, italic) {
            (true, true) => has(&self.bold_italic, c)
                .map(|f| (f, true, true))
                .or_else(|| has(&self.italic, c).map(|f| (f, false, true)))
                .or_else(|| has(&self.bold, c).map(|f| (f, true, false))),
            (true, false) => has(&self.bold, c).map(|f| (f, true, false)),
            (false, true) => has(&self.italic, c).map(|f| (f, false, true)),
            (false, false) => None,
        };
        let (cell_w, cell_h, baseline) = (self.cell_w, self.cell_h, self.baseline);
        self.cache.entry((c, style)).or_insert_with(|| {
            // No bundled face has it: ask macOS for a font that does.
            if face.is_none()
                && !fonts.iter().any(|f| f.has_glyph(c))
                && let Some(m) = emoji::rasterize_fallback(
                    c,
                    cell_w
                        * unicode_width::UnicodeWidthChar::width(c)
                            .unwrap_or(1)
                            .max(1),
                    cell_h,
                    px as f64,
                    baseline,
                )
            {
                return Glyph::new(
                    Metrics {
                        xmin: 0,
                        ymin: baseline as i32 - m.h as i32,
                        width: m.w,
                        height: m.h,
                        ..Metrics::default()
                    },
                    m.alpha,
                );
            }
            let (font, real_bold, real_italic) = face.unwrap_or_else(|| {
                let f = fonts.iter().find(|f| f.has_glyph(c)).unwrap_or(&fonts[0]);
                (f, false, false)
            });
            let (mut metrics, mut bitmap) = font.rasterize(c, px);
            if italic && !real_italic && metrics.width > 0 {
                (metrics, bitmap) = slant(metrics, &bitmap);
            }
            if bold && !real_bold && metrics.width > 0 {
                // No bold face: fake it by smearing the glyph one pixel right.
                let (w, h) = (metrics.width, metrics.height);
                let mut wide = vec![0u8; (w + 1) * h];
                for y in 0..h {
                    for x in 0..=w {
                        let a = if x < w { bitmap[y * w + x] } else { 0 };
                        let b = if x > 0 { bitmap[y * w + x - 1] } else { 0 };
                        wide[y * (w + 1) + x] = a.max(b);
                    }
                }
                metrics.width = w + 1;
                bitmap = wide;
            }
            Glyph::new(metrics, bitmap)
        })
    }

    /// Draws `term` into `area` of the frame.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, term: &Term, opts: &DrawOptions) {
        let layer = frame
            .cache_layer()
            .filter(|_| term.graphics.images.is_empty() && term.graphics.placements.is_empty());
        let Some(layer) = layer else {
            self.draw_terminal(frame, area, term, opts);
            return;
        };
        let style = TerminalStyle::of(term, opts);
        let size = (frame.width, frame.height);
        if let Some(cached) = self.terminal_cache.iter().find(|c| {
            c.area == area
                && c.size == size
                && c.layer == layer
                && c.style == style
                && c.cells.len() == term.rows()
                && c.cells
                    .iter()
                    .enumerate()
                    .all(|(y, cells)| *cells == term.view_row(y).cells)
        }) {
            frame.append(&cached.drawing);
            return;
        }
        let mark = frame.mark().expect("scene frame");
        self.draw_terminal(frame, area, term, opts);
        let drawing = frame.drawn_since(mark);
        self.terminal_cache.retain(|c| c.area != area);
        // Bound the retained primitives as well as the number of panes.
        // A huge terminal still draws normally instead of growing a cache.
        let bytes = drawing
            .layers
            .iter()
            .map(|v| v.capacity() * std::mem::size_of::<super::scene::Prim>())
            .sum::<usize>()
            + (0..term.rows())
                .map(|y| term.view_row(y).cells.len() * std::mem::size_of::<Cell>())
                .sum::<usize>()
            + term.rows() * std::mem::size_of::<Vec<Cell>>()
            + style.matches.capacity() * std::mem::size_of::<Span>();
        // At most 4 MiB of vector payload across four cached panes;
        // masks are shared with the existing glyph cache, never copied.
        if bytes <= 1024 * 1024 {
            if self.terminal_cache.len() >= 4 {
                self.terminal_cache.remove(0);
            }
            self.terminal_cache.push(TerminalDrawing {
                area,
                size,
                layer,
                style,
                cells: (0..term.rows())
                    .map(|y| term.view_row(y).cells.clone())
                    .collect(),
                drawing,
            });
        }
    }

    fn draw_terminal(&mut self, frame: &mut Frame, area: Rect, term: &Term, opts: &DrawOptions) {
        let theme = opts.theme;
        let (width, height) = (frame.width, frame.height);
        // Nothing may spill into a neighboring pane.
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        frame.fill(clip, area.x, area.y, area.w, area.h, theme.background);

        let pad = self.padding_px();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let cursor = term.cursor_on_screen();
        let shape = term.cursor_shape.unwrap_or(opts.cursor_shape);

        self.draw_images(frame, clip, area, term, Layer::UnderColors);
        // Images between cell colors and text need two passes over the
        // cells: colors first, then text.
        let under_text = term.graphics.placements.iter().any(|p| {
            !p.virtual_ && p.alt == term.alt_active() && Layer::of(p.z) == Layer::UnderText
        });
        let passes: &[u8] = if under_text { &[0, 1] } else { &[2] };
        for &pass in passes {
            if pass == 1 {
                self.draw_images(frame, clip, area, term, Layer::UnderText);
            }
            for y in 0..term.rows() {
                // The placeholder cell to the left (kitty images shown
                // through U+10EEEE cells): later cells continue its row.
                let mut left_ph: Option<(graphics::Placeholder, u32, u32)> = None;
                let row = term.view_row(y);
                let line = term.view_to_line(y);
                let top = area.y + pad + y * ch;
                let shaped = opts.ligatures.then(|| {
                    // No ligature under the cursor, so editing stays readable.
                    let cursor_col = cursor.filter(|c| c.1 == y).map(|c| c.0);
                    self.shape_row(row, cursor_col)
                });
                for x in 0..term.cols() {
                    let cell = row.cells.get(x).copied().unwrap_or_default();
                    if cell.flags & flags::WIDE_SPACER != 0 {
                        continue;
                    }
                    let left = area.x + pad + x * cw;
                    let wide = row
                        .cells
                        .get(x + 1)
                        .is_some_and(|c| c.flags & flags::WIDE_SPACER != 0);
                    let cell_px_w = if wide { cw * 2 } else { cw };

                    let (mut fg, mut bg) = resolve_colors(&cell, theme, opts.bold_is_bright);
                    let here = Point { line, col: x };
                    if !opts.matches.is_empty() && search::match_at(opts.matches, here).is_some() {
                        // Search hits: yellow; the selected one: cursor color.
                        fg = theme.background;
                        bg = if opts.current_match.is_some_and(|m| m.contains(here)) {
                            theme.cursor
                        } else {
                            theme.palette[3]
                        };
                    }
                    if term.is_selected(line, x) {
                        fg = theme.selection_foreground;
                        bg = theme.selection_background;
                    }
                    let link = opts.link.is_some_and(|l| l.contains(here));
                    let is_cursor =
                        cursor == Some((x, y)) && !(opts.focused && opts.cursor_blink_off);
                    if is_cursor && shape == CursorShape::Block && opts.focused {
                        fg = theme.cursor_text;
                        bg = theme.cursor;
                    }

                    if bg != theme.background && pass != 1 {
                        frame.fill(clip, left, top, cell_px_w, ch, bg);
                    }
                    if pass == 0 {
                        continue;
                    }
                    let visible = cell.c != ' ' && cell.flags & flags::HIDDEN == 0;
                    let cell_rect = Rect {
                        x: left,
                        y: top,
                        w: cw,
                        h: ch,
                    };
                    let line_px = self.scale.round().max(1.0) as usize;
                    let style = cell.flags & (flags::BOLD | flags::ITALIC);
                    let glyph_kind = shaped
                        .as_ref()
                        .and_then(|s| s.get(x).copied())
                        .unwrap_or(CellGlyph::Normal);
                    let wide = row
                        .cells
                        .get(x + 1)
                        .is_some_and(|n| n.flags & flags::WIDE_SPACER != 0);
                    // A cluster (marks, emoji sequence, image placeholder).
                    let cluster = grapheme::cluster(cell.c);
                    let placeholder = match &cluster {
                        Some(t) => graphics::Placeholder::parse(t, color_id(cell.fg)),
                        None if cell.c == grapheme::PLACEHOLDER => {
                            graphics::Placeholder::parse(&cell.c.to_string(), color_id(cell.fg))
                        }
                        None => None,
                    };
                    if let Some(ph) = placeholder {
                        let (r, c) = ph.after(left_ph);
                        left_ph = Some((ph, r, c));
                        self.draw_placeholder(frame, clip, term, ph.image, (r, c), (left, top));
                    } else {
                        left_ph = None;
                    }
                    if placeholder.is_some() {
                        // Drawn above.
                    } else if let Some(text) = &cluster {
                        if visible && !text.starts_with(grapheme::PLACEHOLDER) {
                            self.draw_cluster(
                                frame,
                                clip,
                                text,
                                style,
                                (left, top),
                                if wide { 2 } else { 1 },
                                fg,
                            );
                        }
                    } else if visible
                        && self.wants_color_emoji(cell.c)
                        && self.draw_emoji(frame, clip, cell.c, left, top, if wide { 2 } else { 1 })
                    {
                        // Drawn in color.
                    } else if visible
                        && !draw_special(frame, clip, cell.c, cell_rect, line_px, fg, bg)
                    {
                        match glyph_kind {
                            CellGlyph::Normal => {
                                self.draw_glyph(frame, clip, cell.c, style, left, top, fg)
                            }
                            CellGlyph::Glyph(id) => {
                                self.draw_glyph_id(frame, clip, id, style, left, top, fg)
                            }
                            CellGlyph::Hidden => {}
                        }
                    }
                    if cell.flags & flags::UNDERLINE != 0 || link {
                        let uy = (top + self.baseline + 1 + self.scale as usize).min(top + ch - 1);
                        frame.fill(clip, left, uy, cell_px_w, self.scale.max(1.0) as usize, fg);
                    }
                    if cell.flags & flags::STRIKE != 0 {
                        let sy = top + ch / 2;
                        frame.fill(clip, left, sy, cell_px_w, self.scale.max(1.0) as usize, fg);
                    }

                    if is_cursor {
                        let thick = (2.0 * self.scale).round().max(1.0) as usize;
                        match (shape, opts.focused) {
                            (CursorShape::Block, true) => {}
                            (CursorShape::Bar, _) => {
                                frame.fill(clip, left, top, thick, ch, theme.cursor)
                            }
                            (CursorShape::Underline, _) => frame.fill(
                                clip,
                                left,
                                top + ch - thick,
                                cell_px_w,
                                thick,
                                theme.cursor,
                            ),
                            (CursorShape::Block, false) => {
                                // Hollow box when the window is not focused.
                                let t = self.scale.max(1.0) as usize;
                                frame.fill(clip, left, top, cell_px_w, t, theme.cursor);
                                frame.fill(clip, left, top + ch - t, cell_px_w, t, theme.cursor);
                                frame.fill(clip, left, top, t, ch, theme.cursor);
                                frame.fill(clip, left + cell_px_w - t, top, t, ch, theme.cursor);
                            }
                        }
                    }
                }
            }
        }
        self.draw_images(frame, clip, area, term, Layer::OverText);
        if opts.opacity < 1.0 {
            // Toward the background: the background color over it.
            let keep = (opts.opacity.clamp(0.0, 1.0) * 255.0) as u8;
            frame.shade(
                clip,
                clip.x,
                clip.y,
                clip.w,
                clip.h,
                theme.background,
                255 - keep,
            );
        }
    }

    /// A one-line box in the top-right corner of `area` (the search bar).
    pub fn draw_overlay(&mut self, frame: &mut Frame, area: Rect, text: &str, theme: &Theme) {
        let (width, height) = (frame.width, frame.height);
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        let (cw, ch) = (self.cell_w, self.cell_h);
        let pad = self.padding_px().max(cw / 2);
        let chars: Vec<char> = text.chars().collect();
        // Room for the text, a cursor and a cell of margin on each side.
        let max_cells = (area.w.saturating_sub(pad * 2) / cw).max(4);
        let shown = &chars[chars.len().saturating_sub(max_cells - 3)..];
        let box_w = (shown.len() + 3) * cw;
        let box_h = ch + ch / 2;
        let left = (area.x + area.w).saturating_sub(box_w + pad);
        let top = area.y + pad / 2;
        let edge = self.scale.round().max(1.0) as usize;
        frame.fill(clip, left, top, box_w, box_h, theme.cursor);
        frame.fill(
            clip,
            left + edge,
            top + edge,
            box_w.saturating_sub(edge * 2),
            box_h.saturating_sub(edge * 2),
            theme.background,
        );
        let ty = top + (box_h - ch) / 2;
        for (i, c) in shown.iter().enumerate() {
            let x = left + cw + i * cw;
            self.draw_glyph(frame, clip, *c, 0, x, ty, theme.foreground);
        }
        let cx = left + cw + shown.len() * cw;
        frame.fill(clip, cx, ty, edge * 2, ch, theme.cursor);
    }

    /// A hollow box around cell (col, row) of a pane drawn in `area` (the
    /// copy mode cursor, which must not hide the text under it).
    pub fn draw_cell_box(&self, frame: &mut Frame, area: Rect, col: usize, row: usize, color: u32) {
        let (width, height) = (frame.width, frame.height);
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        let pad = self.padding_px();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let (x, y) = (area.x + pad + col * cw, area.y + pad + row * ch);
        let t = self.scale.round().max(1.0) as usize * 2;
        frame.fill(clip, x, y, cw, t, color);
        frame.fill(clip, x, y + ch - t, cw, t, color);
        frame.fill(clip, x, y, t, ch, color);
        frame.fill(clip, x + cw - t, y, t, ch, color);
    }

    /// A box of text lines in the bottom part of `area` (the inspector).
    pub fn draw_panel(&mut self, frame: &mut Frame, area: Rect, lines: &[String], theme: &Theme) {
        let (width, height) = (frame.width, frame.height);
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        let (cw, ch) = (self.cell_w, self.cell_h);
        let pad = self.padding_px().max(cw / 2);
        let edge = self.scale.round().max(1.0) as usize;
        let max_rows = (area.h.saturating_sub(pad * 2) / ch).saturating_sub(1);
        let shown = &lines[..lines.len().min(max_rows)];
        let box_w = area.w.saturating_sub(pad * 2);
        let box_h = (shown.len() + 1) * ch;
        let left = area.x + pad;
        let top = (area.y + area.h).saturating_sub(box_h + pad);
        frame.fill(clip, left, top, box_w, box_h, theme.cursor);
        frame.fill(
            clip,
            left + edge,
            top + edge,
            box_w.saturating_sub(edge * 2),
            box_h.saturating_sub(edge * 2),
            theme.background,
        );
        let cells = (box_w / cw).saturating_sub(2);
        for (i, line) in shown.iter().enumerate() {
            let y = top + ch / 2 + i * ch;
            for (j, c) in line.chars().take(cells).enumerate() {
                self.draw_glyph(frame, clip, c, 0, left + cw + j * cw, y, theme.foreground);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_glyph(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        c: char,
        style: u8,
        left: usize,
        top: usize,
        fg: u32,
    ) {
        let baseline = self.baseline as i32;
        let glyph = self.glyph(c, style);
        blit(frame, clip, glyph, baseline, left, top, fg);
    }

    /// Draws glyph `id` of the face for `style` (a shaped ligature glyph).
    #[allow(clippy::too_many_arguments)]
    fn draw_glyph_id(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        id: u16,
        style: u8,
        left: usize,
        top: usize,
        fg: u32,
    ) {
        let baseline = self.baseline as i32;
        let px = self.px();
        if !self.id_cache.contains_key(&(id, style)) {
            let Some(font) = self.face_for(style) else {
                return;
            };
            let (metrics, bitmap) = font.rasterize_indexed(id, px);
            self.id_cache
                .insert((id, style), Glyph::new(metrics, bitmap));
        }
        let glyph = &self.id_cache[&(id, style)];
        blit(frame, clip, glyph, baseline, left, top, fg);
    }

    /// Kitty graphics placements of one layer in view: cut to their
    /// source rectangle, scaled, offset inside their first cell.
    fn draw_images(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        area: Rect,
        term: &Term,
        layer: Layer,
    ) {
        let g = &term.graphics;
        if g.placements.is_empty() {
            return;
        }
        let pad = self.padding_px();
        let (cw, ch) = (self.cell_w.max(1), self.cell_h.max(1));
        let view_top = term.view_to_line(0) as isize;
        // Lower z first, so higher z ends on top.
        let mut shown: Vec<&graphics::Placement> = g
            .placements
            .iter()
            .filter(|p| !p.virtual_ && p.alt == term.alt_active() && Layer::of(p.z) == layer)
            .collect();
        shown.sort_by_key(|p| p.z);
        for p in shown {
            let Some(img) = g.images.get(&p.image) else {
                continue;
            };
            let Some((line, col)) = g.position(p) else {
                continue;
            };
            let src = p.source(img.w, img.h);
            let (w, h) = p.size_px(src.2, src.3, cw, ch);
            if w == 0 || h == 0 || src.2 == 0 || src.3 == 0 {
                continue;
            }
            let left = (area.x + pad + col * cw + p.offset.0 as usize) as isize;
            let top = (area.y + pad) as isize
                + (line as isize - view_top) * ch as isize
                + p.offset.1 as isize;
            if top + h as isize <= clip.y as isize || top >= (clip.y + clip.h) as isize {
                continue;
            }
            // Drawn at its own size: the whole image is one picture and the
            // source rectangle is cut while drawing, so a placement that
            // moves or shows another part of it (`ring view` scrolling)
            // reuses it instead of copying pixels each frame.
            let unscaled = (w, h) == (src.2, src.3);
            let key = if unscaled {
                (
                    p.image,
                    img.serial,
                    img.current,
                    (0, 0, img.w, img.h),
                    img.w,
                    img.h,
                )
            } else {
                (p.image, img.serial, img.current, src, w, h)
            };
            let tick = self.image_tick;
            let entry = self.image_cache.entry(key).or_insert_with(|| {
                let pixels = img.pixels();
                let pic = if unscaled {
                    Pic::new(img.w, img.h, pixels.to_vec())
                } else {
                    let cut: Vec<u32> = if src == (0, 0, img.w, img.h) {
                        pixels.to_vec()
                    } else {
                        (src.1..src.1 + src.3)
                            .flat_map(|y| &pixels[y * img.w + src.0..y * img.w + src.0 + src.2])
                            .copied()
                            .collect()
                    };
                    Pic::new(w, h, scale_image(&cut, src.2, src.3, w, h))
                };
                (pic, tick)
            });
            entry.1 = tick;
            let pic = entry.0.clone();
            let part = if unscaled {
                (src.0, src.1, w, h)
            } else {
                (0, 0, w, h)
            };
            frame.pic(clip, &pic, part, left, top);
        }
        self.forget_images(g);
    }

    /// Drops scaled copies of images that are gone or changed, and ones
    /// no pane drew for a while (another pane's images are kept by use).
    fn forget_images(&mut self, g: &graphics::Graphics) {
        self.image_tick += 1;
        let tick = self.image_tick;
        // A film of sixels is a new picture each frame.
        let pixels: usize = self.image_cache.values().map(|(p, _)| p.data.len()).sum();
        if pixels > IMAGE_CACHE_PIXELS {
            self.image_cache.retain(|_, (_, used)| tick - *used < 32);
        }
        if self.image_cache.len() <= 16 {
            return;
        }
        self.image_cache.retain(|k, (_, used)| {
            let alive = g.images.get(&k.0).is_some_and(|i| i.serial == k.1);
            alive && tick - *used < 2000 || tick - *used < 200
        });
        if self.image_cache.len() > 256 {
            self.image_cache.clear();
        }
    }

    /// One cell of an image shown through unicode placeholders: piece
    /// (`row`, `col`) of the virtual placement's grid, the image fit
    /// into that grid keeping its shape, centered.
    #[allow(clippy::too_many_arguments)]
    fn draw_placeholder(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        term: &Term,
        image: u32,
        (row, col): (u32, u32),
        (left, top): (usize, usize),
    ) {
        let (cw, ch) = (self.cell_w.max(1), self.cell_h.max(1));
        let g = &term.graphics;
        let Some((_, cols, rows)) = g.virtual_target(image, cw, ch) else {
            return;
        };
        let (row, col) = (row as usize, col as usize);
        if row >= rows || col >= cols {
            return;
        }
        let Some(img) = g.images.get(&image) else {
            return;
        };
        let (gw, gh) = (cols * cw, rows * ch);
        let key = (image, img.serial, img.current, (0, 0, cols, rows), gw, gh);
        let tick = self.image_tick;
        let canvas = self.image_cache.entry(key).or_insert_with(|| {
            // Fit inside the grid, centered.
            let (w, h) = if img.w * gh > img.h * gw {
                (gw, (img.h * gw / img.w.max(1)).max(1))
            } else {
                ((img.w * gh / img.h.max(1)).max(1), gh)
            };
            let scaled = scale_image(img.pixels(), img.w, img.h, w, h);
            let (ox, oy) = ((gw - w) / 2, (gh - h) / 2);
            let mut out = vec![0u32; gw * gh];
            for y in 0..h {
                out[(oy + y) * gw + ox..(oy + y) * gw + ox + w]
                    .copy_from_slice(&scaled[y * w..(y + 1) * w]);
            }
            (Pic::new(gw, gh, out), tick)
        });
        canvas.1 = tick;
        let canvas = canvas.0.clone();
        frame.pic(
            clip,
            &canvas,
            (col * cw, row * ch, cw, ch),
            left as isize,
            top as isize,
        );
    }

    /// A grapheme cluster: an emoji sequence as one color picture, else
    /// the base letter with its marks drawn over it.
    #[allow(clippy::too_many_arguments)]
    fn draw_cluster(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        text: &str,
        style: u8,
        (left, top): (usize, usize),
        cells: usize,
        fg: u32,
    ) {
        let emoji_like = text
            .chars()
            .any(|c| emoji::is_emoji(c) || matches!(c, '\u{FE0F}' | '\u{200D}' | '\u{20E3}'));
        if emoji_like {
            let (w, h) = (self.cell_w * cells, self.cell_h);
            let key = (text.to_string(), cells);
            if !self.cluster_cache.contains_key(&key) {
                let emoji = self.emoji.get_or_insert_with(emoji::Emoji::new);
                let bmp = emoji.rasterize_text(text, w, h);
                self.cluster_cache
                    .insert(key.clone(), bmp.map(|b| Pic::new(b.w, b.h, b.pixels)));
            }
            if let Some(pic) = &self.cluster_cache[&key] {
                frame.pic(clip, pic, (0, 0, pic.w, pic.h), left as isize, top as isize);
                return;
            }
        }
        // The base, then its marks: a mark has no advance and is drawn
        // back over the letter before it, so its pen starts after the base.
        let mut chars = text.chars();
        if let Some(base) = chars.next() {
            self.draw_glyph(frame, clip, base, style, left, top, fg);
        }
        let after = left + self.cell_w * cells;
        for c in chars {
            if c != '\u{200D}' && !('\u{FE00}'..='\u{FE0F}').contains(&c) {
                self.draw_glyph(frame, clip, c, style, after, top, fg);
            }
        }
    }

    /// Emoji from the pictograph blocks are always drawn in color; other
    /// emoji-capable symbols (☀ ✔) only when no text font has them.
    fn wants_color_emoji(&self, c: char) -> bool {
        emoji::is_emoji(c) && (c as u32 >= 0x1F000 || !self.fonts.iter().any(|f| f.has_glyph(c)))
    }

    /// Draws `c` from Apple Color Emoji over `cells` cells. False if the
    /// emoji font doesn't have it.
    #[allow(clippy::too_many_arguments)]
    fn draw_emoji(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        c: char,
        left: usize,
        top: usize,
        cells: usize,
    ) -> bool {
        let (w, h) = (self.cell_w * cells, self.cell_h);
        let emoji = self.emoji.get_or_insert_with(emoji::Emoji::new);
        let bmp = self.emoji_cache.entry((c, cells)).or_insert_with(|| {
            emoji
                .rasterize(c, w, h)
                .map(|b| Pic::new(b.w, b.h, b.pixels))
        });
        let Some(pic) = bmp else { return false };
        frame.pic(clip, pic, (0, 0, pic.w, pic.h), left as isize, top as isize);
        true
    }

    /// The real face for a style, if the family has it (index 0 = regular).
    fn face_for(&self, style: u8) -> Option<&Font> {
        match (style & flags::BOLD != 0, style & flags::ITALIC != 0) {
            (false, false) => self.fonts.first().map(|f| &**f),
            (true, false) => self.bold.as_deref(),
            (false, true) => self.italic.as_deref(),
            (true, true) => self.bold_italic.as_deref(),
        }
    }

    /// Ligatures for one row: shapes runs of ASCII cells of one style with
    /// HarfBuzz (rustybuzz) and returns, per column, the glyph to draw
    /// instead of the plain one. Cached by row content.
    fn shape_row(&mut self, row: &Row, cursor_col: Option<usize>) -> Rc<Vec<CellGlyph>> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for cell in &row.cells {
            (cell.c, cell.flags & (flags::BOLD | flags::ITALIC)).hash(&mut h);
        }
        cursor_col.hash(&mut h);
        let key = h.finish();
        if let Some(hit) = self.shape_cache.get(&key) {
            return hit.clone();
        }
        let mut out = vec![CellGlyph::Normal; row.cells.len()];
        let style_of = |c: &Cell| c.flags & (flags::BOLD | flags::ITALIC);
        let shapeable = |x: usize, c: &Cell| {
            c.c.is_ascii_graphic() && c.flags & flags::WIDE_SPACER == 0 && Some(x) != cursor_col
        };
        let mut x = 0;
        while x < row.cells.len() {
            if !shapeable(x, &row.cells[x]) {
                x += 1;
                continue;
            }
            let style = style_of(&row.cells[x]);
            let start = x;
            while x < row.cells.len()
                && shapeable(x, &row.cells[x])
                && style_of(&row.cells[x]) == style
            {
                x += 1;
            }
            if x - start >= 2 {
                let text: String = row.cells[start..x].iter().map(|c| c.c).collect();
                self.shape_run(&text, style, &mut out[start..x]);
            }
        }
        let shaped = Rc::new(out);
        if self.shape_cache.len() > 4096 {
            self.shape_cache.clear();
        }
        self.shape_cache.insert(key, shaped.clone());
        shaped
    }

    /// Shapes one ASCII run into `out` (one entry per character).
    fn shape_run(&self, text: &str, style: u8, out: &mut [CellGlyph]) {
        let idx =
            (style & flags::BOLD != 0) as usize | ((style & flags::ITALIC != 0) as usize) << 1;
        let (Some(shaper), Some(font)) = (&self.shape_data[idx], self.face_for(style)) else {
            return;
        };
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(rustybuzz::Direction::LeftToRight);
        buffer.set_script(rustybuzz::script::LATIN);
        let shaped = rustybuzz::shape_with_plan(&shaper.face, &shaper.plan, buffer);
        let chars: Vec<char> = text.chars().collect();
        let mut covered = vec![false; chars.len()];
        for info in shaped.glyph_infos() {
            // ASCII: byte cluster index == character index.
            let i = info.cluster as usize;
            if i >= chars.len() || covered[i] {
                continue;
            }
            covered[i] = true;
            let id = info.glyph_id as u16;
            if id != font.lookup_glyph_index(chars[i]) {
                out[i] = CellGlyph::Glyph(id);
            }
        }
        // Characters merged into another cell's ligature glyph.
        for (i, c) in covered.iter().enumerate() {
            if !c {
                out[i] = CellGlyph::Hidden;
            }
        }
    }
}

/// Whether `draw_special` draws it.
pub fn is_special(c: char) -> bool {
    box_lines(c).is_some() || matches!(c, '▀'..='▐' | '░'..='▓' | '▔' | '▕')
}

/// Line weights (up, down, left, right) for box-drawing characters:
/// 0 = none, 1 = light, 2 = heavy. Rounded corners are drawn square and
/// dashed lines solid. Double lines are left to the font.
fn box_lines(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' | '┄' | '┈' | '╌' => [0, 0, 1, 1],
        '━' | '┅' | '┉' | '╍' => [0, 0, 2, 2],
        '│' | '┆' | '┊' | '╎' => [1, 1, 0, 0],
        '┃' | '┇' | '┋' | '╏' => [2, 2, 0, 0],
        '┌' | '╭' => [0, 1, 0, 1],
        '┐' | '╮' => [0, 1, 1, 0],
        '└' | '╰' => [1, 0, 0, 1],
        '┘' | '╯' => [1, 0, 1, 0],
        '┏' => [0, 2, 0, 2],
        '┓' => [0, 2, 2, 0],
        '┗' => [2, 0, 0, 2],
        '┛' => [2, 0, 2, 0],
        '├' => [1, 1, 0, 1],
        '┤' => [1, 1, 1, 0],
        '┬' => [0, 1, 1, 1],
        '┴' => [1, 0, 1, 1],
        '┼' => [1, 1, 1, 1],
        '┣' => [2, 2, 0, 2],
        '┫' => [2, 2, 2, 0],
        '┳' => [0, 2, 2, 2],
        '┻' => [2, 0, 2, 2],
        '╋' => [2, 2, 2, 2],
        '╴' => [0, 0, 1, 0],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 0, 0, 1],
        '╷' => [0, 1, 0, 0],
        _ => return None,
    })
}

/// Draws box-drawing and block characters edge to edge, so borders in TUIs
/// connect without gaps (font glyphs don't fill the line height).
/// Returns false if `c` isn't one of them.
#[allow(clippy::too_many_arguments)]
pub fn draw_special(
    frame: &mut Frame,
    clip: Rect,
    c: char,
    r: Rect,
    line_px: usize,
    fg: u32,
    bg: u32,
) -> bool {
    let mut fill =
        |x: usize, y: usize, w: usize, h: usize, color: u32| frame.fill(clip, x, y, w, h, color);
    if let Some([up, down, left, right]) = box_lines(c) {
        let t = |weight: u8| line_px * weight as usize;
        let thick = t(up.max(down).max(left).max(right));
        let cx = r.x + r.w / 2 - thick / 2;
        let cy = r.y + r.h / 2 - thick / 2;
        if left > 0 {
            fill(
                r.x,
                r.y + r.h / 2 - t(left) / 2,
                cx - r.x + thick,
                t(left),
                fg,
            );
        }
        if right > 0 {
            fill(
                cx,
                r.y + r.h / 2 - t(right) / 2,
                r.x + r.w - cx,
                t(right),
                fg,
            );
        }
        if up > 0 {
            fill(r.x + r.w / 2 - t(up) / 2, r.y, t(up), cy - r.y + thick, fg);
        }
        if down > 0 {
            fill(r.x + r.w / 2 - t(down) / 2, cy, t(down), r.y + r.h - cy, fg);
        }
        return true;
    }
    let eighths_h = |n: usize| (r.h * n).div_ceil(8);
    let eighths_w = |n: usize| (r.w * n).div_ceil(8);
    match c {
        '▀' => fill(r.x, r.y, r.w, r.h / 2, fg),
        '▁'..='█' => {
            let n = c as usize - '▀' as usize; // 1..=8 eighths from the bottom
            let h = eighths_h(n);
            fill(r.x, r.y + r.h - h, r.w, h, fg);
        }
        '▉'..='▏' => {
            let n = 8 - (c as usize - '█' as usize); // 7..=1 eighths from the left
            fill(r.x, r.y, eighths_w(n), r.h, fg);
        }
        '▐' => fill(r.x + r.w / 2, r.y, r.w - r.w / 2, r.h, fg),
        '░' => fill(r.x, r.y, r.w, r.h, blend(bg, fg, 64)),
        '▒' => fill(r.x, r.y, r.w, r.h, blend(bg, fg, 128)),
        '▓' => fill(r.x, r.y, r.w, r.h, blend(bg, fg, 192)),
        '▔' => fill(r.x, r.y, r.w, eighths_h(1), fg),
        '▕' => {
            let w = eighths_w(1);
            fill(r.x + r.w - w, r.y, w, r.h, fg)
        }
        _ => return false,
    }
    true
}

/// Synthetic italic: shears the bitmap so rows above the baseline lean
/// right. Used when the family has no italic face (Fira Code, Monaco...).
fn slant(m: Metrics, bitmap: &[u8]) -> (Metrics, Vec<u8>) {
    const SLANT: f32 = 0.2;
    let (w, h) = (m.width, m.height);
    // Height of each row above the baseline (negative = descender).
    let off = |y: usize| ((((h - 1 - y) as i32 + m.ymin) as f32) * SLANT).round() as i32;
    let min = (0..h).map(off).min().unwrap_or(0);
    let max = (0..h).map(off).max().unwrap_or(0);
    let nw = w + (max - min) as usize;
    let mut out = vec![0u8; nw * h];
    for y in 0..h {
        let shift = (off(y) - min) as usize;
        out[y * nw + shift..y * nw + shift + w].copy_from_slice(&bitmap[y * w..(y + 1) * w]);
    }
    let mut metrics = m;
    metrics.width = nw;
    metrics.xmin += min;
    (metrics, out)
}

fn resolve(color: Color, default: u32, theme: &Theme) -> u32 {
    match color {
        Color::Default => default,
        Color::Indexed(i) => theme.indexed(i),
        Color::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
    }
}

pub fn resolve_colors(cell: &Cell, theme: &Theme, bold_is_bright: bool) -> (u32, u32) {
    let fg_color = match cell.fg {
        Color::Indexed(i) if bold_is_bright && i < 8 && cell.flags & flags::BOLD != 0 => {
            Color::Indexed(i + 8)
        }
        c => c,
    };
    let mut fg = resolve(fg_color, theme.foreground, theme);
    let mut bg = resolve(cell.bg, theme.background, theme);
    if cell.flags & flags::INVERSE != 0 {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.flags & flags::DIM != 0 {
        fg = blend(bg, fg, 140);
    }
    (fg, bg)
}

/// Mix `top` over `under` with coverage `a` (0..=255).
/// Resizes premultiplied pixels to `w`×`h`: box average when shrinking
/// (smooth photos), nearest pixel when growing (crisp pixel art).
pub(super) fn scale_image(src: &[u32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u32> {
    let mut out = vec![0u32; w * h];
    if sw == 0 || sh == 0 {
        return out;
    }
    for y in 0..h {
        let y0 = y * sh / h;
        let y1 = ((y + 1) * sh / h).max(y0 + 1).min(sh);
        for x in 0..w {
            let x0 = x * sw / w;
            let x1 = ((x + 1) * sw / w).max(x0 + 1).min(sw);
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                for &p in &src[sy * sw + x0..sy * sw + x1] {
                    for (i, a) in acc.iter_mut().enumerate() {
                        *a += (p >> (24 - 8 * i)) & 0xff;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            out[y * w + x] = acc
                .iter()
                .enumerate()
                .fold(0, |v, (i, a)| v | ((a + n / 2) / n) << (24 - 8 * i));
        }
    }
    out
}

/// A color as a kitty image id: a palette index or 24-bit RGB.
fn color_id(c: Color) -> u32 {
    match c {
        Color::Default => 0,
        Color::Indexed(n) => n as u32,
        Color::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
    }
}

/// `a` moved toward `b` by `t` (0..1).
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    blend(a, b, (t.clamp(0.0, 1.0) * 255.0) as u8)
}

/// Fills `r` (clipped to `clip` and the frame).
pub fn fill(frame: &mut Frame, clip: Rect, r: Rect, color: u32) {
    frame.fill(clip, r.x, r.y, r.w, r.h, color);
}

/// A `t`-pixel frame just inside `r`.
pub fn outline(frame: &mut Frame, clip: Rect, r: Rect, t: usize, color: u32) {
    frame.fill(clip, r.x, r.y, r.w, t, color);
    frame.fill(clip, r.x, (r.y + r.h).saturating_sub(t), r.w, t, color);
    frame.fill(clip, r.x, r.y, t, r.h, color);
    frame.fill(clip, (r.x + r.w).saturating_sub(t), r.y, t, r.h, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_terminal_reuses_drawing_and_invalidates_on_visual_changes() {
        use super::super::{parser::Parser, scene::Scene};
        let mut renderer = Renderer::new("JetBrains Mono", 14.0, 0.0, 1.0).unwrap();
        let mut term = Term::new(40, 10, 100);
        let mut parser = Parser::new();
        parser.advance(&mut term, b"hello cache");
        let mut theme = Theme::builtin("ringmaster").unwrap();
        let area = Rect {
            x: 0,
            y: 0,
            w: 400,
            h: 200,
        };
        let mut scene = Scene::default();
        let draw = |r: &mut Renderer, term: &Term, theme: &Theme, scene: &mut Scene| {
            scene.reset(400, 200);
            r.draw(
                &mut Frame::scene(scene),
                area,
                term,
                &DrawOptions {
                    theme,
                    cursor_shape: CursorShape::Block,
                    focused: true,
                    opacity: 1.0,
                    bold_is_bright: false,
                    matches: &[],
                    current_match: None,
                    link: None,
                    cursor_blink_off: false,
                    ligatures: true,
                },
            );
        };
        draw(&mut renderer, &term, &theme, &mut scene);
        let first = renderer.terminal_cache[0].drawing.layers[0].as_ptr();
        draw(&mut renderer, &term, &theme, &mut scene);
        assert_eq!(first, renderer.terminal_cache[0].drawing.layers[0].as_ptr());
        parser.advance(&mut term, b"!");
        draw(&mut renderer, &term, &theme, &mut scene);
        assert_eq!(renderer.terminal_cache[0].cells[0], term.view_row(0).cells);
        theme.foreground ^= 0xffffff;
        draw(&mut renderer, &term, &theme, &mut scene);
        assert_eq!(renderer.terminal_cache[0].style.theme, theme);
        renderer.set_font_size(18.0);
        assert!(renderer.terminal_cache.is_empty());
    }

    fn scene_signature(scene: &super::super::scene::Scene) -> Vec<Vec<u64>> {
        use super::super::scene::Prim;
        [&scene.prims, &scene.over, &scene.top]
            .into_iter()
            .enumerate()
            .flat_map(|(layer, prims)| {
                prims.iter().map(move |p| {
                    let mut fields = vec![layer as u64];
                    match p {
                        Prim::Rect {
                            x,
                            y,
                            w,
                            h,
                            color,
                            alpha,
                        } => fields.extend([
                            0,
                            *x as u64,
                            *y as u64,
                            *w as u64,
                            *h as u64,
                            *color as u64,
                            *alpha as u64,
                        ]),
                        Prim::Mask {
                            x,
                            y,
                            w,
                            h,
                            mask,
                            src,
                            color,
                            alpha,
                        } => fields.extend([
                            1,
                            *x as u64,
                            *y as u64,
                            *w as u64,
                            *h as u64,
                            mask.id,
                            src.0 as u64,
                            src.1 as u64,
                            *color as u64,
                            *alpha as u64,
                        ]),
                        Prim::Pic {
                            x,
                            y,
                            w,
                            h,
                            pic,
                            src,
                            alpha,
                        } => fields.extend([
                            2,
                            *x as u64,
                            *y as u64,
                            *w as u64,
                            *h as u64,
                            pic.id,
                            src.0 as u64,
                            src.1 as u64,
                            *alpha as u64,
                        ]),
                    }
                    fields
                })
            })
            .collect()
    }

    #[test]
    fn cached_drawing_matches_uncached_through_selection_search_scroll_and_cursor_changes() {
        use super::super::{grid::Selection, parser::Parser, scene::Scene};
        let mut r = Renderer::new("JetBrains Mono", 14.0, 2.0, 1.0).unwrap();
        let mut t = Term::new(40, 10, 100);
        let mut parser = Parser::new();
        parser.advance(
            &mut t,
            "hello -> cache\r\n\x1b[31mcolored é text\x1b[0m".as_bytes(),
        );
        let mut theme = Theme::builtin("ringmaster").unwrap();
        let area = Rect {
            x: 3,
            y: 5,
            w: 390,
            h: 190,
        };
        let span = Span {
            start: Point { line: 0, col: 1 },
            end: Point { line: 0, col: 4 },
        };
        for case in 0..16 {
            match case {
                1 => t.selection = Some(Selection::new(span.start, span.end)),
                2 => t.selection.as_mut().unwrap().block = true,
                3 => parser.advance(&mut t, b"\x1b[2J\x1b[Hreplaced screen"),
                4 => parser.advance(&mut t, b"\x1b[?1049halt screen"),
                5 => parser.advance(&mut t, b"\x1b[?1049l"),
                6 => parser.advance(&mut t, b"\x1b[?25l"),
                7 => parser.advance(&mut t, b"\x1b[?25h\x1b[5 q"),
                8 => {
                    for _ in 0..15 {
                        parser.advance(&mut t, b"scroll\r\n");
                    }
                    t.scroll_view(3);
                }
                9 => theme = Theme::builtin("ringmaster-light").unwrap(),
                10 => r.set_scale(1.5),
                11 => t.resize(32, 8),
                _ => {}
            }
            let opts = DrawOptions {
                theme: &theme,
                cursor_shape: CursorShape::Block,
                focused: case != 12,
                opacity: if case == 13 { 0.5 } else { 1.0 },
                bold_is_bright: case % 2 == 0,
                matches: if case == 14 {
                    std::slice::from_ref(&span)
                } else {
                    &[]
                },
                current_match: (case == 14).then_some(span),
                link: (case == 15).then_some(span),
                cursor_blink_off: case % 2 != 0,
                ligatures: case % 3 != 0,
            };
            let mut want = Scene::default();
            want.reset(400, 200);
            r.draw_terminal(&mut Frame::scene(&mut want), area, &t, &opts);
            let signature = scene_signature(&want);
            for _ in 0..2 {
                let mut got = Scene::default();
                got.reset(400, 200);
                r.draw(&mut Frame::scene(&mut got), area, &t, &opts);
                assert_eq!(scene_signature(&got), signature, "case {case}");
            }
        }
        // Motion and layer belong to the destination frame. Never reuse
        // primitives recorded under another transformation or layer.
        for (layer, fade, shift) in [(1, 255, (0, 0)), (2, 128, (4, -3))] {
            let opts = DrawOptions {
                theme: &theme,
                cursor_shape: CursorShape::Bar,
                focused: true,
                opacity: 1.0,
                bold_is_bright: false,
                matches: &[],
                current_match: None,
                link: None,
                cursor_blink_off: false,
                ligatures: true,
            };
            let mut got = Scene::default();
            got.reset(400, 200);
            let mut frame = Frame::scene(&mut got);
            frame.set_layer(layer);
            frame.set_motion(fade, shift);
            r.draw(&mut frame, area, &t, &opts);
            let mut want = Scene::default();
            want.reset(400, 200);
            let mut frame = Frame::scene(&mut want);
            frame.set_layer(layer);
            frame.set_motion(fade, shift);
            r.draw_terminal(&mut frame, area, &t, &opts);
            assert_eq!(scene_signature(&got), scene_signature(&want));
        }
    }

    #[test]
    fn terminal_cache_is_bounded_and_images_bypass_it() {
        use super::super::{parser::Parser, scene::Scene};
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 1.0).unwrap();
        let mut t = Term::new(40, 10, 100);
        let mut parser = Parser::new();
        parser.advance(&mut t, b"text");
        let theme = Theme::builtin("ringmaster").unwrap();
        let opts = DrawOptions {
            theme: &theme,
            cursor_shape: CursorShape::Block,
            focused: false,
            opacity: 1.0,
            bold_is_bright: false,
            matches: &[],
            current_match: None,
            link: None,
            cursor_blink_off: false,
            ligatures: false,
        };
        let mut scene = Scene::default();
        for x in 0..10 {
            scene.reset(500, 200);
            r.draw(
                &mut Frame::scene(&mut scene),
                Rect {
                    x,
                    y: 0,
                    w: 400,
                    h: 200,
                },
                &t,
                &opts,
            );
            assert!(r.terminal_cache.len() <= 4);
        }
        parser.advance(&mut t, b"\x1b_Ga=T,f=32,s=1,v=1;/////w==\x1b\\");
        assert!(!t.graphics.images.is_empty());
        let area = Rect {
            x: 9,
            y: 0,
            w: 400,
            h: 200,
        };
        let mut want = Scene::default();
        want.reset(500, 200);
        r.draw_terminal(&mut Frame::scene(&mut want), area, &t, &opts);
        scene.reset(500, 200);
        r.draw(&mut Frame::scene(&mut scene), area, &t, &opts);
        assert_eq!(scene_signature(&scene), scene_signature(&want));
        assert_eq!(r.terminal_cache.len(), 4);
        // A large blank screen must not retain a massive cell snapshot.
        t = Term::new(1000, 100, 100);
        scene.reset(500, 200);
        r.draw(&mut Frame::scene(&mut scene), area, &t, &opts);
        assert!(r.terminal_cache.iter().all(|c| c.area != area));
    }

    /// A SIXEL and an iTerm2 image on screen, dot for dot, also after the
    /// terminal was rebuilt from a snapshot; and a second pane that shares
    /// the renderer has its own picture.
    #[test]
    fn inline_images_are_drawn_where_their_cells_are() {
        use super::super::parser::Parser;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 1.0).unwrap();
        let (cw, ch) = (r.cell_w, r.cell_h);
        let (w, h) = (cw * 8, ch * 4);
        let theme = Theme::builtin("ringmaster").unwrap();
        let mut shot = |t: &Term| {
            let opts = DrawOptions {
                theme: &theme,
                cursor_shape: CursorShape::Block,
                focused: false,
                opacity: 1.0,
                bold_is_bright: false,
                matches: &[],
                current_match: None,
                link: None,
                cursor_blink_off: true,
                ligatures: false,
            };
            let mut px = vec![0u32; w * h];
            let area = Rect { x: 0, y: 0, w, h };
            r.draw(&mut Frame::pixels(&mut px, w, h), area, t, &opts);
            px.iter().map(|p| p & 0xff_ffff).collect::<Vec<u32>>()
        };
        let term = |s: &str| {
            let mut t = Term::new(8, 4, 100);
            t.set_cell_px((cw, ch));
            Parser::new().advance(&mut t, format!("\x1b[?25l{s}").as_bytes());
            t
        };
        let red = "\x1b[2;3H\x1bPq#1;2;100;0;0!10~-!3~!4?!3~\x1b\\";
        let t = term(red);
        let got = shot(&t);
        let empty = shot(&term(""));
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x.wrapping_sub(2 * cw), y.wrapping_sub(ch));
                let hole = dy >= 6 && (3..7).contains(&dx);
                let want = match dx < 10 && dy < 12 && !hole {
                    true => 0xff0000,
                    false => empty[y * w + x],
                };
                assert_eq!(got[y * w + x], want, "{x},{y}");
            }
        }
        let mut back = term("");
        Parser::new().advance(&mut back, &t.snapshot());
        assert_eq!(shot(&back), got, "after a snapshot");
        // Same number, same size, another pane, and one after a reset.
        let blue = red.replace("100;0;0", "0;0;100");
        let at = ch * w + 2 * cw;
        assert_eq!(shot(&term(&blue))[at], 0x0000ff);
        assert_eq!(shot(&term(&format!("{red}\x1bc{blue}")))[at], 0x0000ff);
        // Stretched over two cells: half red, half blue on the theme.
        let png = super::super::grid::base64_encode(&super::super::pictures::tests::png());
        let args = "inline=1;width=2;height=1;preserveAspectRatio=0";
        let got = shot(&term(&format!("\x1b]1337;File={args}:{png}\x07")));
        let half = super::super::scene::over_premultiplied(theme.background, 0x80000080);
        for y in 0..ch {
            for x in 0..cw * 2 {
                let want = if x < cw { 0xff0000 } else { half & 0xff_ffff };
                assert_eq!(got[y * w + x], want, "{x},{y}");
            }
        }
        // Text takes its cell back.
        let got = shot(&term(&format!("{red}\x1b[2;3H ")));
        assert_eq!((got[at], got[at + cw]), (empty[at], 0xff0000));
    }

    #[test]
    fn repeated_terminal_redraw_cost() {
        use super::super::{parser::Parser, scene::Scene};
        use std::{hint::black_box, time::Instant};
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).unwrap();
        let mut t = Term::new(160, 50, 100);
        let mut parser = Parser::new();
        for _ in 0..49 {
            parser.advance(
                &mut t,
                format!("{}\r\n", "agent output -> ".repeat(10)).as_bytes(),
            );
        }
        let theme = Theme::builtin("ringmaster").unwrap();
        let opts = DrawOptions {
            theme: &theme,
            cursor_shape: CursorShape::Block,
            focused: true,
            opacity: 1.0,
            bold_is_bright: false,
            matches: &[],
            current_match: None,
            link: None,
            cursor_blink_off: false,
            ligatures: true,
        };
        let area = Rect {
            x: 0,
            y: 0,
            w: 3200,
            h: 1800,
        };
        let mut scene = Scene::default();
        scene.reset(3200, 1800);
        r.draw(&mut Frame::scene(&mut scene), area, &t, &opts);
        let started = Instant::now();
        for _ in 0..200 {
            scene.reset(3200, 1800);
            r.draw_terminal(&mut Frame::scene(&mut scene), area, &t, &opts);
            black_box(&scene);
        }
        let uncached = started.elapsed();
        let started = Instant::now();
        for _ in 0..200 {
            scene.reset(3200, 1800);
            r.draw(&mut Frame::scene(&mut scene), area, &t, &opts);
            black_box(&scene);
        }
        let cached = started.elapsed();
        eprintln!("200 text-pane redraws, 160x50: uncached {uncached:?}, cached {cached:?}");
        assert_eq!(r.terminal_cache.len(), 1);
    }

    /// The interface keeps its size when the font family changes (it
    /// jumped with every family), and still follows the font size.
    #[test]
    fn the_interface_cell_ignores_the_font_family() {
        let jb = Renderer::new("JetBrains Mono", 17.0, 0.0, 2.0).unwrap();
        let fira = Renderer::new("Fira Code", 17.0, 0.0, 2.0).unwrap();
        assert_ne!(
            (jb.cell_w, jb.cell_h),
            (fira.cell_w, fira.cell_h),
            "the terminal cells differ"
        );
        assert_eq!((jb.ui_w, jb.ui_h), (fira.ui_w, fira.ui_h));
        assert_eq!(
            (jb.ui_w, jb.ui_h),
            (jb.cell_w, jb.cell_h),
            "JetBrains Mono's own cell"
        );
        assert_eq!(jb.ui_baseline_px(), fira.ui_baseline_px());
        assert_eq!(jb.ui_baseline_px(), jb.baseline_px(), "and its baseline");
        let mut big = Renderer::new("Fira Code", 17.0, 0.0, 2.0).unwrap();
        big.set_font_size(24.0);
        assert!(big.ui_h > fira.ui_h, "it follows the size");
    }

    #[test]
    fn windows_share_parsed_fonts() {
        let a = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let b = Renderer::new("JetBrains Mono", 20.0, 0.0, 1.0).expect("font");
        assert_eq!(a.fonts.len(), b.fonts.len());
        for (x, y) in a.fonts.iter().zip(&b.fonts) {
            assert!(Rc::ptr_eq(x, y), "one parse per font, not per renderer");
        }
        let same = |x: &Option<Rc<Font>>, y: &Option<Rc<Font>>| match (x, y) {
            (Some(x), Some(y)) => Rc::ptr_eq(x, y),
            (None, None) => true,
            _ => false,
        };
        assert!(same(&a.bold, &b.bold) && same(&a.italic, &b.italic));
        assert!(same(&a.bold_italic, &b.bold_italic));
        // Another family gets its own fonts (the fallbacks stay shared).
        let c = Renderer::new("Fira Code", 14.0, 0.0, 2.0).expect("font");
        assert!(!Rc::ptr_eq(&a.fonts[0], &c.fonts[0]));
        assert!(Rc::ptr_eq(&a.fonts[1], &c.fonts[1]));
    }

    #[test]
    fn no_huge_fallback_font() {
        // fontdue parses all of a font's outlines up front: Arial Unicode
        // (~50k glyphs) cost ~400 MB per window.
        assert!(FALLBACK_FONTS.iter().all(|p| !p.contains("Arial Unicode")));
        for p in FALLBACK_FONTS {
            let size = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            assert!(size < 8 << 20, "{p}: {size} bytes");
        }
    }

    #[test]
    fn characters_no_bundled_font_has_come_from_macos() {
        // Once drawn from Arial Unicode: CJK, Hangul, rare math, circled
        // digits (emoji-capable but not in Apple Color Emoji).
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        for c in ['中', '한', 'ア', '∰', '❶', '➓', 'Ж', '→', '⏺', '✻'] {
            let g = r.glyph(c, 0);
            let ink = g.mask.data.iter().filter(|&&a| a > 0).count();
            assert!(ink > 0, "{c} draws nothing");
        }
    }

    #[test]
    fn slant_leans_top_right() {
        // A 1-pixel-wide vertical bar, 10 rows, sitting on the baseline.
        let m = Metrics {
            width: 1,
            height: 10,
            ymin: 0,
            ..Default::default()
        };
        let (sm, bits) = slant(m, &[255; 10]);
        assert_eq!(sm.width, 3);
        let col = |y: usize| {
            bits[y * sm.width..(y + 1) * sm.width]
                .iter()
                .position(|&a| a > 0)
        };
        assert_eq!(col(9), Some(0)); // bottom row stays put
        assert_eq!(col(0), Some(2)); // top row moved right
    }

    #[test]
    fn scale_image_averages_and_repeats() {
        let src = [0xff_ff0000, 0xff_0000ff];
        assert_eq!(scale_image(&src, 2, 1, 1, 1), vec![0xff_800080]);
        assert_eq!(
            scale_image(&src, 2, 1, 4, 1),
            vec![0xffff0000, 0xffff0000, 0xff0000ff, 0xff0000ff]
        );
    }

    #[test]
    fn shapes_ligatures() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 1.0).expect("font");
        let mut term = Term::new(20, 2, 0);
        crate::engine::parser::Parser::new().advance(&mut term, b"a->b");
        let row = term.view_row(0).clone();
        let shaped = r.shape_row(&row, None);
        assert_eq!(shaped[0], CellGlyph::Normal);
        assert!(
            matches!(shaped[1], CellGlyph::Glyph(_)),
            "{:?}",
            &shaped[..4]
        );
        assert!(matches!(shaped[2], CellGlyph::Glyph(_) | CellGlyph::Hidden));
        assert_eq!(shaped[3], CellGlyph::Normal);
        let shaped = r.shape_row(&row, Some(1));
        assert_eq!(shaped[1], CellGlyph::Normal);
        assert_eq!(shaped[2], CellGlyph::Normal);
    }

    #[test]
    fn cell_adjust() {
        assert_eq!(CellAdjust::parse(""), Ok(CellAdjust::None));
        assert_eq!(CellAdjust::parse("2"), Ok(CellAdjust::Points(2.0)));
        assert_eq!(CellAdjust::parse(" 10% "), Ok(CellAdjust::Percent(10.0)));
        assert!(CellAdjust::parse("big").is_err());
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w, r.cell_h);
        r.set_cell_adjust(CellAdjust::Points(1.0), CellAdjust::Percent(50.0));
        assert_eq!(r.cell_w, w + 2, "points scale with the display");
        assert!(r.cell_h >= h * 3 / 2 - 1 && r.cell_h <= h * 3 / 2 + 1);
        assert!(r.baseline < r.cell_h);
    }
}
