//! CPU renderer: draws a terminal pane into a 0x00RRGGBB pixel buffer
//! (softbuffer) using glyphs rasterized by fontdue.

use std::collections::HashMap;
use std::fs;
use std::rc::Rc;

use fontdue::{Font, FontSettings, Metrics};

use super::emoji;
use super::fonts::{self, FontData};
use super::grapheme;
use super::graphics;
use super::grid::{Cell, Color, CursorShape, Point, Row, Term, flags};
use super::layout::Rect;
use super::search::{self, Span};
use crate::config::Theme;

/// Tried in order for characters the main font doesn't have.
const FALLBACK_FONTS: &[&str] = &[
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
];

struct Glyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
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

/// Copies an alpha bitmap glyph onto the frame in color `fg`.
#[allow(clippy::too_many_arguments)]
fn blit(
    buf: &mut [u32],
    stride: usize,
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
    for row in 0..m.height {
        let py = gy + row as i32;
        if py < clip.y as i32 || py >= (clip.y + clip.h) as i32 {
            continue;
        }
        for col in 0..m.width {
            let px = gx + col as i32;
            if px < clip.x as i32 || px >= (clip.x + clip.w) as i32 {
                continue;
            }
            let a = glyph.bitmap[row * m.width + col];
            if a == 0 {
                continue;
            }
            let i = py as usize * stride + px as usize;
            buf[i] = blend(buf[i], fg, a);
        }
    }
}

pub struct Renderer {
    /// Main font first, then fallbacks.
    fonts: Vec<Font>,
    /// The family's real bold / italic faces, if it has them.
    bold: Option<Font>,
    italic: Option<Font>,
    bold_italic: Option<Font>,
    /// Font size in points (logical pixels), before scaling.
    font_size: f32,
    padding: f32,
    scale: f32,
    pub cell_w: usize,
    pub cell_h: usize,
    /// adjust_cell_width / adjust_cell_height.
    adjust: (CellAdjust, CellAdjust),
    baseline: usize,
    /// Key: character and style (`flags::BOLD | flags::ITALIC` bits).
    cache: HashMap<(char, u8), Glyph>,
    /// Shaped glyphs by (glyph id, style), for ligatures.
    id_cache: HashMap<(u16, u8), Glyph>,
    /// Font bytes per style (regular, bold, italic, bold italic) for
    /// shaping; None where the family has no real face.
    shape_data: [Option<fonts::FontData>; 4],
    /// Ligature shaping per row content.
    shape_cache: HashMap<u64, Rc<Vec<CellGlyph>>>,
    /// Color emoji (loaded on first use) and drawn emoji by (char, width).
    emoji: Option<emoji::Emoji>,
    emoji_cache: HashMap<(char, usize), Option<emoji::Bitmap>>,
    /// Emoji sequences drawn by (text, width).
    cluster_cache: HashMap<(String, usize), Option<emoji::Bitmap>>,
    /// Kitty images cut and scaled for a placement.
    image_cache: HashMap<ImageKey, Rc<Vec<u32>>>,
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

/// The window's pixel buffer.
pub struct Frame<'a> {
    pub buf: &'a mut [u32],
    pub width: usize,
    pub height: usize,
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

fn load_file(path: &str) -> Option<Font> {
    let bytes = fs::read(path).ok()?;
    Font::from_bytes(bytes, FontSettings::default()).ok()
}

impl Renderer {
    /// `family` is a font family name ("JetBrains Mono", "Menlo") or a path.
    pub fn new(family: &str, font_size: f32, padding: f32, scale: f32) -> Result<Renderer, String> {
        let resolved = fonts::resolve(family).or_else(|e| {
            eprintln!("silk: font: {e}; using {}", fonts::DEFAULT_FAMILY);
            fonts::resolve(fonts::DEFAULT_FAMILY)
        })?;
        let main = to_font(&resolved.regular, &resolved.name)?;
        let face =
            |f: &Option<fonts::FontData>| f.as_ref().and_then(|b| to_font(b, &resolved.name).ok());
        let bold = face(&resolved.bold);
        let italic = face(&resolved.italic);
        let bold_italic = face(&resolved.bold_italic);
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
            baseline: 1,
            cache: HashMap::new(),
            id_cache: HashMap::new(),
            shape_data: [
                Some(resolved.regular.clone()),
                resolved.bold.clone(),
                resolved.italic.clone(),
                resolved.bold_italic.clone(),
            ],
            shape_cache: HashMap::new(),
            adjust: Default::default(),
            emoji: None,
            emoji_cache: HashMap::new(),
            image_cache: HashMap::new(),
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
        // Extra height is split above and below the text.
        let extra = self.cell_h as f32 - natural_h;
        self.baseline = (ascent + gap / 2.0 + extra / 2.0).ceil().max(1.0) as usize;
        self.cache.clear();
        self.id_cache.clear();
        self.emoji_cache.clear();
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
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
        fn has(f: &Option<Font>, c: char) -> Option<&Font> {
            f.as_ref().filter(|f| f.has_glyph(c))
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
                return Glyph {
                    metrics: Metrics {
                        xmin: 0,
                        ymin: baseline as i32 - m.h as i32,
                        width: m.w,
                        height: m.h,
                        ..Metrics::default()
                    },
                    bitmap: m.alpha,
                };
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
            Glyph { metrics, bitmap }
        })
    }

    /// Draws `term` into `area` of the frame.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, term: &Term, opts: &DrawOptions) {
        let theme = opts.theme;
        let (width, height) = (frame.width, frame.height);
        let buf = &mut *frame.buf;
        // Nothing may spill into a neighboring pane.
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        let stride = width;
        fill_rect(
            buf,
            stride,
            clip,
            area.x,
            area.y,
            area.w,
            area.h,
            theme.background,
        );

        let pad = self.padding_px();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let cursor = term.cursor_on_screen();
        let shape = term.cursor_shape.unwrap_or(opts.cursor_shape);

        self.draw_images(buf, stride, clip, area, term, Layer::UnderColors);
        // Images between cell colors and text need two passes over the
        // cells: colors first, then text.
        let under_text = term.graphics.placements.iter().any(|p| {
            !p.virtual_ && p.alt == term.alt_active() && Layer::of(p.z) == Layer::UnderText
        });
        let passes: &[u8] = if under_text { &[0, 1] } else { &[2] };
        for &pass in passes {
            if pass == 1 {
                self.draw_images(buf, stride, clip, area, term, Layer::UnderText);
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
                        fill_rect(buf, stride, clip, left, top, cell_px_w, ch, bg);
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
                        self.draw_placeholder(
                            buf,
                            stride,
                            clip,
                            term,
                            ph.image,
                            (r, c),
                            (left, top),
                        );
                    } else {
                        left_ph = None;
                    }
                    if placeholder.is_some() {
                        // Drawn above.
                    } else if let Some(text) = &cluster {
                        if visible && !text.starts_with(grapheme::PLACEHOLDER) {
                            self.draw_cluster(
                                buf,
                                stride,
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
                        && self.draw_emoji(
                            buf,
                            stride,
                            clip,
                            cell.c,
                            left,
                            top,
                            if wide { 2 } else { 1 },
                        )
                    {
                        // Drawn in color.
                    } else if visible
                        && !draw_special(buf, stride, clip, cell.c, cell_rect, line_px, fg, bg)
                    {
                        match glyph_kind {
                            CellGlyph::Normal => {
                                self.draw_glyph(buf, stride, clip, cell.c, style, left, top, fg)
                            }
                            CellGlyph::Glyph(id) => {
                                self.draw_glyph_id(buf, stride, clip, id, style, left, top, fg)
                            }
                            CellGlyph::Hidden => {}
                        }
                    }
                    if cell.flags & flags::UNDERLINE != 0 || link {
                        let uy = (top + self.baseline + 1 + self.scale as usize).min(top + ch - 1);
                        fill_rect(
                            buf,
                            stride,
                            clip,
                            left,
                            uy,
                            cell_px_w,
                            self.scale.max(1.0) as usize,
                            fg,
                        );
                    }
                    if cell.flags & flags::STRIKE != 0 {
                        let sy = top + ch / 2;
                        fill_rect(
                            buf,
                            stride,
                            clip,
                            left,
                            sy,
                            cell_px_w,
                            self.scale.max(1.0) as usize,
                            fg,
                        );
                    }

                    if is_cursor {
                        let thick = (2.0 * self.scale).round().max(1.0) as usize;
                        match (shape, opts.focused) {
                            (CursorShape::Block, true) => {}
                            (CursorShape::Bar, _) => {
                                fill_rect(buf, stride, clip, left, top, thick, ch, theme.cursor)
                            }
                            (CursorShape::Underline, _) => fill_rect(
                                buf,
                                stride,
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
                                fill_rect(buf, stride, clip, left, top, cell_px_w, t, theme.cursor);
                                fill_rect(
                                    buf,
                                    stride,
                                    clip,
                                    left,
                                    top + ch - t,
                                    cell_px_w,
                                    t,
                                    theme.cursor,
                                );
                                fill_rect(buf, stride, clip, left, top, t, ch, theme.cursor);
                                fill_rect(
                                    buf,
                                    stride,
                                    clip,
                                    left + cell_px_w - t,
                                    top,
                                    t,
                                    ch,
                                    theme.cursor,
                                );
                            }
                        }
                    }
                }
            }
        }
        self.draw_images(buf, stride, clip, area, term, Layer::OverText);
        if opts.opacity < 1.0 {
            let keep = (opts.opacity.clamp(0.0, 1.0) * 255.0) as u8;
            for y in clip.y..clip.y + clip.h {
                for px in &mut buf[y * stride + clip.x..y * stride + clip.x + clip.w] {
                    *px = blend(theme.background, *px, keep);
                }
            }
        }
    }

    /// A one-line box in the top-right corner of `area` (the search bar).
    pub fn draw_overlay(&mut self, frame: &mut Frame, area: Rect, text: &str, theme: &Theme) {
        let (width, height) = (frame.width, frame.height);
        let buf = &mut *frame.buf;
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
        fill_rect(buf, width, clip, left, top, box_w, box_h, theme.cursor);
        fill_rect(
            buf,
            width,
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
            self.draw_glyph(buf, width, clip, *c, 0, x, ty, theme.foreground);
        }
        let cx = left + cw + shown.len() * cw;
        fill_rect(buf, width, clip, cx, ty, edge * 2, ch, theme.cursor);
    }

    /// Draws `text` with its top-left at (x, y), at most `max_cells` cells
    /// wide ("…" when cut), clipped to `clip`. Returns the cells used.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        frame: &mut Frame,
        clip: Rect,
        x: usize,
        y: usize,
        text: &str,
        color: u32,
        bold: bool,
        max_cells: usize,
    ) -> usize {
        let clip = clip_to(clip, frame.width, frame.height);
        let style = if bold { flags::BOLD } else { 0 };
        let chars: Vec<char> = text.chars().collect();
        let shown: Vec<char> = if chars.len() > max_cells {
            if max_cells == 0 {
                return 0;
            }
            chars[..max_cells - 1]
                .iter()
                .copied()
                .chain(['…'])
                .collect()
        } else {
            chars
        };
        let stride = frame.width;
        for (i, c) in shown.iter().enumerate() {
            self.draw_glyph(
                frame.buf,
                stride,
                clip,
                *c,
                style,
                x + i * self.cell_w,
                y,
                color,
            );
        }
        shown.len()
    }

    /// A hollow box around cell (col, row) of a pane drawn in `area` (the
    /// copy mode cursor, which must not hide the text under it).
    pub fn draw_cell_box(&self, frame: &mut Frame, area: Rect, col: usize, row: usize, color: u32) {
        let (width, height) = (frame.width, frame.height);
        let buf = &mut *frame.buf;
        let clip = Rect {
            w: area.w.min(width.saturating_sub(area.x)),
            h: area.h.min(height.saturating_sub(area.y)),
            ..area
        };
        let pad = self.padding_px();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let (x, y) = (area.x + pad + col * cw, area.y + pad + row * ch);
        let t = self.scale.round().max(1.0) as usize * 2;
        fill_rect(buf, width, clip, x, y, cw, t, color);
        fill_rect(buf, width, clip, x, y + ch - t, cw, t, color);
        fill_rect(buf, width, clip, x, y, t, ch, color);
        fill_rect(buf, width, clip, x + cw - t, y, t, ch, color);
    }

    /// A box of text lines in the bottom part of `area` (the inspector).
    pub fn draw_panel(&mut self, frame: &mut Frame, area: Rect, lines: &[String], theme: &Theme) {
        let (width, height) = (frame.width, frame.height);
        let buf = &mut *frame.buf;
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
        fill_rect(buf, width, clip, left, top, box_w, box_h, theme.cursor);
        fill_rect(
            buf,
            width,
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
                self.draw_glyph(
                    buf,
                    width,
                    clip,
                    c,
                    0,
                    left + cw + j * cw,
                    y,
                    theme.foreground,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_glyph(
        &mut self,
        buf: &mut [u32],
        stride: usize,
        clip: Rect,
        c: char,
        style: u8,
        left: usize,
        top: usize,
        fg: u32,
    ) {
        let baseline = self.baseline as i32;
        let glyph = self.glyph(c, style);
        blit(buf, stride, clip, glyph, baseline, left, top, fg);
    }

    /// Draws glyph `id` of the face for `style` (a shaped ligature glyph).
    #[allow(clippy::too_many_arguments)]
    fn draw_glyph_id(
        &mut self,
        buf: &mut [u32],
        stride: usize,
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
            self.id_cache.insert((id, style), Glyph { metrics, bitmap });
        }
        let glyph = &self.id_cache[&(id, style)];
        blit(buf, stride, clip, glyph, baseline, left, top, fg);
    }

    /// Kitty graphics placements of one layer in view: cut to their
    /// source rectangle, scaled, offset inside their first cell.
    fn draw_images(
        &mut self,
        buf: &mut [u32],
        stride: usize,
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
            let key = (p.image, img.serial, img.current, src, w, h);
            let scaled = self
                .image_cache
                .entry(key)
                .or_insert_with(|| {
                    let pixels = img.pixels();
                    let cut: Vec<u32> = if src == (0, 0, img.w, img.h) {
                        pixels.to_vec()
                    } else {
                        (src.1..src.1 + src.3)
                            .flat_map(|y| &pixels[y * img.w + src.0..y * img.w + src.0 + src.2])
                            .copied()
                            .collect()
                    };
                    Rc::new(scale_image(&cut, src.2, src.3, w, h))
                })
                .clone();
            for y in 0..h {
                let py = top + y as isize;
                if py < clip.y as isize || py >= (clip.y + clip.h) as isize {
                    continue;
                }
                for x in 0..w {
                    let px = left + x as isize;
                    if px < clip.x as isize || px >= (clip.x + clip.w) as isize {
                        continue;
                    }
                    let src = scaled[y * w + x];
                    if src >> 24 == 0 {
                        continue;
                    }
                    let i = py as usize * stride + px as usize;
                    buf[i] = over_premultiplied(buf[i], src);
                }
            }
        }
        // Scaled copies of images that are gone, resized or animated on.
        if self.image_cache.len() > 128 {
            self.image_cache.clear();
        }
    }

    /// One cell of an image shown through unicode placeholders: piece
    /// (`row`, `col`) of the virtual placement's grid, the image fit
    /// into that grid keeping its shape, centered.
    #[allow(clippy::too_many_arguments)]
    fn draw_placeholder(
        &mut self,
        buf: &mut [u32],
        stride: usize,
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
        let canvas = self
            .image_cache
            .entry(key)
            .or_insert_with(|| {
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
                Rc::new(out)
            })
            .clone();
        for y in 0..ch {
            let py = top + y;
            if py < clip.y || py >= clip.y + clip.h {
                continue;
            }
            for x in 0..cw {
                let px = left + x;
                if px < clip.x || px >= clip.x + clip.w {
                    continue;
                }
                let src = canvas[(row * ch + y) * gw + col * cw + x];
                if src >> 24 != 0 {
                    let i = py * stride + px;
                    buf[i] = over_premultiplied(buf[i], src);
                }
            }
        }
    }

    /// A grapheme cluster: an emoji sequence as one color picture, else
    /// the base letter with its marks drawn over it.
    #[allow(clippy::too_many_arguments)]
    fn draw_cluster(
        &mut self,
        buf: &mut [u32],
        stride: usize,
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
                self.cluster_cache.insert(key.clone(), bmp);
            }
            if let Some(bmp) = &self.cluster_cache[&key] {
                for y in 0..bmp.h {
                    let py = top + y;
                    if py < clip.y || py >= clip.y + clip.h {
                        continue;
                    }
                    for x in 0..bmp.w {
                        let px = left + x;
                        if px < clip.x || px >= clip.x + clip.w {
                            continue;
                        }
                        let src = bmp.pixels[y * bmp.w + x];
                        if src >> 24 != 0 {
                            let i = py * stride + px;
                            buf[i] = over_premultiplied(buf[i], src);
                        }
                    }
                }
                return;
            }
        }
        // The base, then its marks: a mark has no advance and is drawn
        // back over the letter before it, so its pen starts after the base.
        let mut chars = text.chars();
        if let Some(base) = chars.next() {
            self.draw_glyph(buf, stride, clip, base, style, left, top, fg);
        }
        let after = left + self.cell_w * cells;
        for c in chars {
            if c != '\u{200D}' && !('\u{FE00}'..='\u{FE0F}').contains(&c) {
                self.draw_glyph(buf, stride, clip, c, style, after, top, fg);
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
        buf: &mut [u32],
        stride: usize,
        clip: Rect,
        c: char,
        left: usize,
        top: usize,
        cells: usize,
    ) -> bool {
        let (w, h) = (self.cell_w * cells, self.cell_h);
        let emoji = self.emoji.get_or_insert_with(emoji::Emoji::new);
        let bmp = self
            .emoji_cache
            .entry((c, cells))
            .or_insert_with(|| emoji.rasterize(c, w, h));
        let Some(bmp) = bmp else { return false };
        for y in 0..bmp.h {
            let py = top + y;
            if py < clip.y || py >= clip.y + clip.h {
                continue;
            }
            for x in 0..bmp.w {
                let px = left + x;
                if px < clip.x || px >= clip.x + clip.w {
                    continue;
                }
                let src = bmp.pixels[y * bmp.w + x];
                if src >> 24 == 0 {
                    continue;
                }
                let i = py * stride + px;
                buf[i] = over_premultiplied(buf[i], src);
            }
        }
        true
    }

    /// The real face for a style, if the family has it (index 0 = regular).
    fn face_for(&self, style: u8) -> Option<&Font> {
        match (style & flags::BOLD != 0, style & flags::ITALIC != 0) {
            (false, false) => self.fonts.first(),
            (true, false) => self.bold.as_ref(),
            (false, true) => self.italic.as_ref(),
            (true, true) => self.bold_italic.as_ref(),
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
        let (Some(data), Some(font)) = (&self.shape_data[idx], self.face_for(style)) else {
            return;
        };
        let Some(face) = rustybuzz::Face::from_slice(&data.bytes, data.index) else {
            return;
        };
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        let shaped = rustybuzz::shape(&face, &[], buffer);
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
fn draw_special(
    buf: &mut [u32],
    stride: usize,
    clip: Rect,
    c: char,
    r: Rect,
    line_px: usize,
    fg: u32,
    bg: u32,
) -> bool {
    let mut fill = |x: usize, y: usize, w: usize, h: usize, color: u32| {
        fill_rect(buf, stride, clip, x, y, w, h, color)
    };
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

fn resolve_colors(cell: &Cell, theme: &Theme, bold_is_bright: bool) -> (u32, u32) {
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
fn scale_image(src: &[u32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u32> {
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

/// Premultiplied 0xAARRGGBB `top` over opaque 0x00RRGGBB `under`.
fn over_premultiplied(under: u32, top: u32) -> u32 {
    let a = top >> 24;
    let mix = |shift: u32| {
        let u = (under >> shift) & 0xff;
        let t = (top >> shift) & 0xff;
        (t + u * (255 - a) / 255).min(255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

pub fn blend(under: u32, top: u32, a: u8) -> u32 {
    let a = a as u32;
    let mix = |shift: u32| {
        let u = (under >> shift) & 0xff;
        let t = (top >> shift) & 0xff;
        ((t * a + u * (255 - a)) / 255) << shift
    };
    mix(16) | mix(8) | mix(0)
}

fn clip_to(clip: Rect, width: usize, height: usize) -> Rect {
    let x = clip.x.min(width);
    let y = clip.y.min(height);
    Rect {
        x,
        y,
        w: clip.w.min(width - x),
        h: clip.h.min(height - y),
    }
}

/// Fills `r` (clipped to `clip` and the frame).
pub fn fill(frame: &mut Frame, clip: Rect, r: Rect, color: u32) {
    let clip = clip_to(clip, frame.width, frame.height);
    fill_rect(frame.buf, frame.width, clip, r.x, r.y, r.w, r.h, color);
}

/// A `t`-pixel frame just inside `r`.
pub fn outline(frame: &mut Frame, clip: Rect, r: Rect, t: usize, color: u32) {
    let clip = clip_to(clip, frame.width, frame.height);
    let b = frame.width;
    fill_rect(frame.buf, b, clip, r.x, r.y, r.w, t, color);
    fill_rect(
        frame.buf,
        b,
        clip,
        r.x,
        (r.y + r.h).saturating_sub(t),
        r.w,
        t,
        color,
    );
    fill_rect(frame.buf, b, clip, r.x, r.y, t, r.h, color);
    fill_rect(
        frame.buf,
        b,
        clip,
        (r.x + r.w).saturating_sub(t),
        r.y,
        t,
        r.h,
        color,
    );
}

/// Fills a rectangle, cut to `clip`. `stride` is the buffer's row width.
#[allow(clippy::too_many_arguments)]
pub fn fill_rect(
    buf: &mut [u32],
    stride: usize,
    clip: Rect,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    color: u32,
) {
    let x0 = x.max(clip.x);
    let y0 = y.max(clip.y);
    let x1 = (x + w).min(clip.x + clip.w);
    let y1 = (y + h).min(clip.y + clip.h);
    if x0 >= x1 {
        return;
    }
    for row in y0..y1 {
        buf[row * stride + x0..row * stride + x1].fill(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn over_premultiplied_endpoints() {
        assert_eq!(over_premultiplied(0x123456, 0xff_ff0000), 0xff0000);
        assert_eq!(over_premultiplied(0x123456, 0), 0x123456);
        assert_eq!(over_premultiplied(0x000000, 0x80_800000), 0x800000);
    }

    #[test]
    fn blend_endpoints() {
        assert_eq!(blend(0x000000, 0xffffff, 255), 0xffffff);
        assert_eq!(blend(0x123456, 0xffffff, 0), 0x123456);
    }

    #[test]
    fn fill_rect_clips() {
        let mut buf = vec![0u32; 4 * 3];
        let clip = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 3,
        };
        fill_rect(&mut buf, 4, clip, 2, 1, 10, 10, 7);
        assert_eq!(buf, [0, 0, 0, 0, 0, 0, 7, 7, 0, 0, 7, 7]);
    }

    /// JetBrains Mono's `->` becomes ligature glyphs; plain text and the
    /// cell under the cursor stay as they are.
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
