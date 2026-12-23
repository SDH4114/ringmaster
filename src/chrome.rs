//! Ringmaster's own interface around the terminals, like herdr-app's: the
//! sidebar, the tab row, pane headers, toasts, buttons. Every part draws
//! into the frame and records what its clickable pieces do
//! (`Painter::hits`), so everything drawn also works with the mouse.

use crate::config::Theme;
use crate::engine::layout::Rect;
use crate::engine::render::{self, Frame, Renderer, mix};
use crate::engine::scene::Mask;
use crate::sidebar::{Click, Kind, Row, Scroll, Tone};
use crate::uifont;
use std::rc::Rc;
use std::sync::Arc;

/// Braille spinner for working agents.
pub const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// The interface colors, made from the terminal theme.
#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub bg: u32,
    pub fg: u32,
    /// Secondary text.
    pub dim: u32,
    /// Sidebar and tab row background.
    pub chrome: u32,
    pub line: u32,
    pub hover: u32,
    pub selected: u32,
    pub accent: u32,
    pub alert: u32,
    pub done: u32,
    pub working: u32,
    /// The accent: the theme's (Ringmaster's gold), else the system's
    /// (System Settings > Appearance). Menu and list selection, primary
    /// buttons, switches, the focused field.
    pub tint: u32,
    /// Text and icons on an accent fill: black on a light accent (gold,
    /// yellow), white on a dark one, so they stay readable.
    pub on_tint: u32,
}

/// Readable text over `color`: near-black when it is light, else white.
fn on(color: u32) -> u32 {
    let ch = |shift: u32| f64::from((color >> shift) & 0xff) / 255.0;
    let lum = 0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0);
    if lum > 0.5 { 0x16130c } else { 0xffffff }
}

static SYSTEM_ACCENT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x0a84ff);

/// Sets the accent color the interface uses (read from macOS at launch).
pub fn set_system_accent(rgb: u32) {
    SYSTEM_ACCENT.store(rgb & 0xffffff, std::sync::atomic::Ordering::Relaxed);
}

/// Sizes and weights of interface text, like Apple's text styles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    /// Ordinary text (13 pt next to a 14 pt terminal font).
    Body,
    /// The current or important item.
    Emphasis,
    /// A panel's title (Settings, New Space).
    Title,
    /// Big text of an empty state.
    Large,
    /// What the user types in a large field (Spotlight's query).
    Input,
    /// Section names in sidebars and groups.
    Heading,
    /// Secondary lines, hints, folders.
    Caption,
    /// A space's or tab's name.
    Name,
    /// The current one's name, or an item's title on a sheet.
    NameStrong,
    /// Small bold words in a pill (an agent's state).
    Badge,
}

impl Style {
    fn scale(self) -> f64 {
        match self {
            Style::Body | Style::Emphasis | Style::Name | Style::NameStrong => 1.0,
            Style::Title | Style::Input => 1.3,
            Style::Large => 1.6,
            Style::Heading | Style::Badge => 0.84,
            Style::Caption => 0.88,
        }
    }

    fn weight(self) -> uifont::Weight {
        match self {
            Style::Body | Style::Caption | Style::Input => uifont::Weight::Regular,
            Style::Name => uifont::Weight::Regular,
            Style::Emphasis
            | Style::Badge
            | Style::Title
            | Style::Large
            | Style::Heading
            | Style::NameStrong => uifont::Weight::Bold,
        }
    }
}

impl Colors {
    pub fn of(theme: &Theme) -> Colors {
        let chrome = mix(theme.background, theme.foreground, 0.05);
        // The theme's own accent (Ringmaster's gold), else the system's.
        let tint = theme
            .accent
            .unwrap_or_else(|| SYSTEM_ACCENT.load(std::sync::atomic::Ordering::Relaxed));
        Colors {
            bg: theme.background,
            fg: theme.foreground,
            dim: mix(theme.background, theme.foreground, 0.55),
            chrome,
            line: theme.split_divider,
            hover: mix(chrome, theme.foreground, 0.08),
            selected: mix(chrome, theme.foreground, 0.12),
            // Red means "needs you"; the current place is marked in a
            // neutral light color.
            accent: mix(theme.background, theme.foreground, 0.7),
            alert: theme.palette[9],
            done: theme.palette[10],
            working: theme.palette[11],
            tint,
            on_tint: on(tint),
        }
    }

    /// The color that stands for an agent tone.
    pub fn tone(&self, tone: Tone) -> u32 {
        match tone {
            Tone::Alert => self.alert,
            Tone::Done => self.done,
            Tone::Working => self.working,
            Tone::Current => self.accent,
            Tone::Normal => self.fg,
            Tone::Dim => self.dim,
        }
    }
}

pub struct Painter<'a, 'b, H> {
    pub r: &'a mut Renderer,
    pub frame: &'a mut Frame<'b>,
    pub c: Colors,
    /// The mouse, in frame pixels.
    pub hover: Option<(f64, f64)>,
    /// Animation frame (spinners).
    pub tick: usize,
    /// Clickable parts drawn so far; later entries are on top.
    pub hits: Vec<(Rect, H)>,
    /// Panels are Liquid Glass (GPU on macOS 26+): no solid backgrounds,
    /// highlights see-through.
    pub glass: bool,
    /// Drawing stays inside this part of the frame (None = all of it).
    pub clip: Option<Rect>,
}

impl<H: Clone> Painter<'_, '_, H> {
    /// The interface's cell (not the terminal font's: the interface keeps
    /// its size when the font family changes).
    pub fn cw(&self) -> usize {
        self.r.ui_w
    }

    pub fn ch(&self) -> usize {
        self.r.ui_h
    }

    /// Thin line width (1 point).
    pub fn px(&self) -> usize {
        self.r.scale().round().max(1.0) as usize
    }

    pub fn whole(&self) -> Rect {
        self.clip.unwrap_or(Rect {
            x: 0,
            y: 0,
            w: self.frame.width,
            h: self.frame.height,
        })
    }

    pub fn hovered(&self, r: Rect) -> bool {
        self.hover.is_some_and(|(x, y)| r.contains(x, y))
    }

    pub fn fill(&mut self, r: Rect, color: u32) {
        let clip = self.whole();
        render::fill(self.frame, clip, r, color);
    }

    /// `color` over what is drawn, `alpha` 0..=255 (clipped to the frame).
    pub fn fill_alpha(&mut self, r: Rect, color: u32, alpha: u8) {
        let clip = self.whole();
        self.frame.shade(clip, r.x, r.y, r.w, r.h, color, alpha);
    }

    /// A rounded rectangle: `radius` px corners (at most half its
    /// shorter side), `alpha` 0..=255 over what is drawn.
    pub fn round_alpha(&mut self, r: Rect, radius: usize, color: u32, alpha: u8) {
        if r.w == 0 || r.h == 0 || alpha == 0 {
            return;
        }
        let rad = radius.min(r.w / 2).min(r.h / 2);
        let clip = self.whole();
        let band = |p: &mut Self, x: usize, y: usize, w: usize, h: usize| {
            if w > 0 && h > 0 {
                if alpha == 255 {
                    render::fill(p.frame, clip, Rect { x, y, w, h }, color);
                } else {
                    p.frame.shade(clip, x, y, w, h, color, alpha);
                }
            }
        };
        band(self, r.x + rad, r.y, r.w - 2 * rad, rad);
        band(self, r.x, r.y + rad, r.w, r.h - 2 * rad);
        band(self, r.x + rad, r.y + r.h - rad, r.w - 2 * rad, rad);
        if rad == 0 {
            return;
        }
        let corners = corner_masks(rad, alpha);
        let (x0, y0) = (r.x as isize, r.y as isize);
        let (x1, y1) = ((r.x + r.w - rad) as isize, (r.y + r.h - rad) as isize);
        for (m, (x, y)) in corners.iter().zip([(x0, y0), (x1, y0), (x0, y1), (x1, y1)]) {
            self.frame.mask(clip, m, x, y, color);
        }
    }

    /// A floating panel (menus, palette, settings): a soft shadow, a thin
    /// light edge and rounded corners, like a macOS popover.
    pub fn panel(&mut self, r: Rect, bg: u32) {
        let rad = self.radius() * 2;
        self.panel_radius(r, bg, rad);
    }

    /// `panel` with its own corner radius.
    pub fn panel_radius(&mut self, r: Rect, bg: u32, rad: usize) {
        let px = self.px();
        if self.glass {
            // Floating panels (and all drawn after them) sit above the
            // bars and their content.
            self.frame.set_layer(2);
        }
        if self.glass_panel(r, rad) {
            // A faint wash of the theme keeps text readable on busy
            // backgrounds without hiding the glass.
            self.round_alpha(r, rad, bg, 70);
            return;
        }
        // The shadow: a few widening, fainter layers, a bit lower.
        for (grow, alpha) in [(px * 8, 18u8), (px * 5, 26), (px * 2, 40)] {
            let s = Rect {
                x: r.x.saturating_sub(grow),
                y: (r.y + px * 3).saturating_sub(grow / 2),
                w: r.w + 2 * grow,
                h: r.h + grow + px * 2,
            };
            self.round_alpha(s, rad + grow, 0x000000, alpha);
        }
        let edge = mix(bg, self.c.fg, 0.16);
        self.round(r, rad, edge);
        let inner = Rect {
            x: r.x + px,
            y: r.y + px,
            w: r.w.saturating_sub(2 * px),
            h: r.h.saturating_sub(2 * px),
        };
        self.round(inner, rad.saturating_sub(px), bg);
    }

    /// A soft shadow under a floating block (nothing on glass: the glass
    /// has its own).
    pub fn shadow(&mut self, r: Rect, rad: usize) {
        if self.glass {
            return;
        }
        let px = self.px();
        for (grow, alpha) in [(px * 8, 18u8), (px * 5, 26), (px * 2, 40)] {
            let s = Rect {
                x: r.x.saturating_sub(grow),
                y: (r.y + px * 3).saturating_sub(grow / 2),
                w: r.w + 2 * grow,
                h: r.h + grow + px * 2,
            };
            self.round_alpha(s, rad + grow, 0x000000, alpha);
        }
    }

    /// A macOS switch in `r` (a capsule track and a round knob), green
    /// when on.
    pub fn switch(&mut self, r: Rect, on: bool) {
        let c = self.c;
        let track = if on {
            c.tint
        } else {
            mix(c.chrome, c.fg, 0.22)
        };
        self.round(r, r.h / 2, track);
        let pad = (r.h / 10).max(self.px());
        let d = r.h - 2 * pad;
        let knob = Rect {
            x: if on { r.x + r.w - pad - d } else { r.x + pad },
            y: r.y + pad,
            w: d,
            h: d,
        };
        self.round(knob, d / 2, 0xf4f4f4);
    }

    /// A rounded box with a `t` px edge in `edge` and `fill` inside.
    pub fn ring(&mut self, r: Rect, radius: usize, t: usize, edge: u32, fill: u32) {
        self.round(r, radius, edge);
        let inner = Rect {
            x: r.x + t,
            y: r.y + t,
            w: r.w.saturating_sub(2 * t),
            h: r.h.saturating_sub(2 * t),
        };
        self.round(inner, radius.saturating_sub(t), fill);
    }

    pub fn round(&mut self, r: Rect, radius: usize, color: u32) {
        // On glass, solid highlight colors would hide it: they become a
        // see-through wash of the text color instead.
        if self.glass {
            let wash = if color == self.c.selected {
                Some(34)
            } else if color == self.c.hover {
                Some(20)
            } else {
                None
            };
            if let Some(a) = wash {
                let fg = self.c.fg;
                self.round_alpha(r, radius, fg, a);
                return;
            }
        }
        self.round_alpha(r, radius, color, 255);
    }

    /// A Liquid Glass panel at `r` (nothing on the CPU or without glass).
    pub fn glass_panel(&mut self, r: Rect, radius: usize) -> bool {
        let level = self.frame.layer().max(1);
        self.glass
            && self.frame.glass(crate::engine::scene::Glass {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                radius,
                level,
                alpha: 255,
            })
    }

    /// `r` made smaller by `m` on every side.
    pub fn inset(r: Rect, m: usize) -> Rect {
        Rect {
            x: r.x + m,
            y: r.y + m,
            w: r.w.saturating_sub(2 * m),
            h: r.h.saturating_sub(2 * m),
        }
    }

    /// Corner radius for rows and buttons (about 6 pt).
    pub fn radius(&self) -> usize {
        (self.ch() * 3 / 10).max(2)
    }

    /// An SF Symbol in a `size` px square at (x, y), tinted `color`; false
    /// when the system has no such symbol (draw a text mark instead).
    pub fn symbol(
        &mut self,
        name: &'static str,
        x: usize,
        y: usize,
        size: usize,
        color: u32,
        weight: crate::symbols::Weight,
    ) -> bool {
        let Some(m) = crate::symbols::mask(name, size, weight) else {
            return false;
        };
        let clip = self.whole();
        self.frame.mask(clip, &m, x as isize, y as isize, color);
        true
    }

    /// Symbol size that sits well in a line of text.
    pub fn symbol_px(&self) -> usize {
        self.ch() * 3 / 4
    }

    pub fn outline(&mut self, r: Rect, t: usize, color: u32) {
        let clip = self.whole();
        render::outline(self.frame, clip, r, t, color);
    }

    /// Text at (x, y) within `clip`, at most `max` cells. Returns cells.
    #[allow(clippy::too_many_arguments)]
    pub fn text_in(
        &mut self,
        clip: Rect,
        x: usize,
        y: usize,
        s: &str,
        color: u32,
        bold: bool,
        max: usize,
    ) -> usize {
        let weight = if bold {
            uifont::Weight::Bold
        } else {
            uifont::Weight::Regular
        };
        self.text_weighted(clip, x, y, s, color, weight, max)
    }

    /// A name (a tab's) in the display face, at most `max` cells.
    #[allow(clippy::too_many_arguments)]
    pub fn name(
        &mut self,
        x: usize,
        y: usize,
        s: &str,
        color: u32,
        strong: bool,
        max: usize,
    ) -> usize {
        let weight = if strong {
            uifont::Weight::Bold
        } else {
            uifont::Weight::Regular
        };
        let clip = self.whole();
        self.text_weighted(clip, x, y, s, color, weight, max)
    }

    #[allow(clippy::too_many_arguments)]
    fn text_weighted(
        &mut self,
        clip: Rect,
        x: usize,
        y: usize,
        s: &str,
        color: u32,
        weight: uifont::Weight,
        max: usize,
    ) -> usize {
        let (px, cw) = (self.ui_px(), self.cw());
        // Layouts budget a cell a character (they were made for the
        // terminal font): text within that many characters is never cut,
        // even where SF draws a wide symbol (⌘, ⌥) a bit over a cell.
        let shown = if s.chars().count() <= max {
            s.to_string()
        } else {
            uifont::fit(s, px, weight, max * cw)
        };
        let Some(line) = uifont::line(&shown, px, weight) else {
            return 0;
        };
        // On the interface cell's baseline, so rows keep their rhythm
        // whatever the terminal font is.
        let top = (y + self.r.ui_baseline_px()) as isize - line.baseline as isize;
        self.frame
            .mask(clip, &line.mask, x as isize - 1, top, color);
        line.width.div_ceil(cw.max(1))
    }

    /// The interface font's size in pixels: a bit under the terminal's
    /// (13 pt next to a 14 pt terminal font), like a native sidebar.
    pub fn ui_px(&self) -> f64 {
        let pt = (self.r.font_size() as f64 * 0.93).clamp(11.0, 22.0);
        pt * self.r.scale() as f64
    }

    /// Text in `style`, vertically centered in the line box `[y, y +
    /// line_h)`, cut with "…" to `max_w` px. Returns its width in px.
    #[allow(clippy::too_many_arguments)]
    pub fn label(
        &mut self,
        x: usize,
        y: usize,
        line_h: usize,
        s: &str,
        color: u32,
        style: Style,
        max_w: usize,
    ) -> usize {
        let px = self.ui_px() * style.scale();
        let weight = style.weight();
        let shown = uifont::fit(s, px, weight, max_w);
        let Some(line) = uifont::line(&shown, px, weight) else {
            return 0;
        };
        // Center the font's ascent+descent box (the mask is that plus a
        // pixel each side) in the line.
        let top = y as isize + (line_h as isize - line.mask.h as isize) / 2;
        let clip = self.whole();
        self.frame
            .mask(clip, &line.mask, x as isize - 1, top, color);
        line.width
    }

    /// Width of `s` in `style`, px.
    pub fn label_w(&self, s: &str, style: Style) -> usize {
        uifont::width(s, self.ui_px() * style.scale(), style.weight())
    }

    /// How many pixels `s` takes in the interface font.
    pub fn text_w(&self, s: &str, bold: bool) -> usize {
        let weight = if bold {
            uifont::Weight::Bold
        } else {
            uifont::Weight::Regular
        };
        uifont::width(s, self.ui_px(), weight)
    }

    pub fn text(
        &mut self,
        x: usize,
        y: usize,
        s: &str,
        color: u32,
        bold: bool,
        max: usize,
    ) -> usize {
        let clip = self.whole();
        self.text_in(clip, x, y, s, color, bold, max)
    }

    /// A program's logo, `size` px square at (x, y); mono marks in `tint`.
    pub fn icon(&mut self, x: usize, y: usize, size: usize, icon: &crate::icons::Icon, tint: u32) {
        let w = self.frame.width;
        let plain = self.clip.is_none() && self.frame.shift() == (0, 0);
        if let Some(buf) = self.frame.buf_mut().filter(|_| plain) {
            crate::icons::draw(buf, w, x, y, size, icon, tint);
        } else if let Some(pic) = crate::icons::pic(icon, size, tint) {
            let clip = self.whole();
            self.frame
                .pic(clip, &pic, (0, 0, size, size), x as isize, y as isize);
        }
    }

    /// Logo size for a line of text: a bit under the cell height, and no
    /// wider than two cells.
    pub fn icon_px(&self) -> usize {
        (self.ch() * 85 / 100).min(2 * self.cw() - self.px())
    }

    pub fn hit(&mut self, r: Rect, h: H) {
        // A panel that is still moving in: its parts are where they show.
        // What went past the left or upper edge is cut off.
        let (dx, dy) = self.frame.shift();
        let mv = |v: usize, len: usize, d: isize| {
            let from = v as isize + d;
            let to = (from + len as isize).max(0) as usize;
            let from = from.max(0) as usize;
            (from, to - from)
        };
        let (x, w) = mv(r.x, r.w, dx);
        let (y, h_) = mv(r.y, r.h, dy);
        self.hits.push((Rect { x, y, w, h: h_ }, h));
    }

    /// A small text button at (x, y): the label with a cell of room on
    /// each side, highlighted under the mouse. Returns its rectangle.
    pub fn button(
        &mut self,
        x: usize,
        y: usize,
        h_px: usize,
        label: &str,
        color: u32,
        h: H,
    ) -> Rect {
        let cells = label.chars().count() + 2;
        let r = Rect {
            x,
            y,
            w: cells * self.cw(),
            h: h_px,
        };
        if self.hovered(r) {
            let (c, rad) = (self.c.hover, self.radius());
            self.round(r, rad, c);
        }
        let ty = y + h_px.saturating_sub(self.ch()) / 2;
        let cw = self.cw();
        self.text(x + cw, ty, label, color, false, cells);
        self.hit(r, h);
        r
    }

    /// A square button with an SF Symbol (a text mark where the system
    /// has none), its hover a rounded square. Returns its rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn icon_button(
        &mut self,
        x: usize,
        y: usize,
        size: usize,
        symbol: &'static str,
        fallback: &str,
        color: u32,
        h: H,
    ) -> Rect {
        let r = Rect {
            x,
            y,
            w: size,
            h: size,
        };
        let over = self.hovered(r);
        if over {
            let (c, rad) = (self.c.hover, self.radius());
            self.round(r, rad, c);
        }
        let tint = if over { self.c.fg } else { color };
        let s = self.symbol_px().min(size);
        let (sx, sy) = (x + (size - s) / 2, y + (size - s) / 2);
        if !self.symbol(symbol, sx, sy, s, tint, crate::symbols::Weight::Medium) {
            let ty = y + size.saturating_sub(self.ch()) / 2;
            let tx = x + size.saturating_sub(self.text_w(fallback, false)) / 2;
            self.text(tx, ty, fallback, tint, false, 2);
        }
        self.hit(r, h);
        r
    }

    /// Text right-aligned so it ends at `right`; returns where it starts.
    pub fn text_right(&mut self, right: usize, y: usize, s: &str, color: u32, max: usize) -> usize {
        let w = if s.chars().count() <= max {
            self.text_w(s, false)
        } else {
            max * self.cw()
        };
        let x = right.saturating_sub(w);
        self.text(x, y, s, color, false, max);
        x
    }

    /// A pill: `s` on a tinted background of `color`.
    pub fn pill(&mut self, right: usize, y: usize, s: &str, color: u32, under: u32) -> usize {
        let cw = self.cw();
        let n = s.chars().count();
        let x = right.saturating_sub((n + 1) * cw);
        let r = Rect {
            x: x.saturating_sub(cw / 2),
            y,
            w: (n + 1) * cw,
            h: self.ch(),
        };
        let tint = mix(under, color, 0.22);
        self.round(r, r.h / 2, tint);
        let line = self.ch();
        self.label(x, y, line, s, color, Style::Badge, r.w);
        r.x
    }
}

pub(crate) type Corners = Rc<[Arc<Mask>; 4]>;

thread_local! {
    static CORNERS: std::cell::RefCell<std::collections::HashMap<(usize, u8), Corners>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Antialiased quarter circles of radius `rad` (4×4 samples a pixel):
/// top-left, top-right, bottom-left, bottom-right; coverage × `alpha`.
pub(crate) fn corner_masks(rad: usize, alpha: u8) -> Corners {
    if let Some(hit) = CORNERS.with(|c| c.borrow().get(&(rad, alpha)).cloned()) {
        return hit;
    }
    let r = rad as f64;
    // Coverage of pixel (x, y) of the top-left corner (center at r, r).
    let cover = |x: usize, y: usize| -> u8 {
        let mut n = 0;
        for sy in 0..4 {
            for sx in 0..4 {
                let px = x as f64 + (sx as f64 + 0.5) / 4.0;
                let py = y as f64 + (sy as f64 + 0.5) / 4.0;
                if (px - r).powi(2) + (py - r).powi(2) <= r * r {
                    n += 1;
                }
            }
        }
        (n * alpha as u32 / 16) as u8
    };
    let tl: Vec<u8> = (0..rad * rad).map(|i| cover(i % rad, i / rad)).collect();
    let flip = |fx: bool, fy: bool| -> Vec<u8> {
        (0..rad * rad)
            .map(|i| {
                let (x, y) = (i % rad, i / rad);
                let sx = if fx { rad - 1 - x } else { x };
                let sy = if fy { rad - 1 - y } else { y };
                tl[sy * rad + sx]
            })
            .collect()
    };
    let made = Rc::new([
        Mask::new(rad, rad, tl.clone()),
        Mask::new(rad, rad, flip(true, false)),
        Mask::new(rad, rad, flip(false, true)),
        Mask::new(rad, rad, flip(true, true)),
    ]);
    CORNERS.with(|c| c.borrow_mut().insert((rad, alpha), made.clone()));
    made
}

/// The mark drawn for an agent tone: a spinner while working.
pub fn mark_glyph(mark: &str, tone: Tone, tick: usize) -> String {
    if tone == Tone::Working {
        SPINNER[tick % SPINNER.len()].to_string()
    } else {
        mark.to_string()
    }
}

/// A sidebar row's hover buttons, left to right: (symbol, text mark,
/// click).
fn row_buttons<W, P>(row: &Row<W, P>) -> Vec<(&'static str, &'static str, &Click<W, P>)> {
    let mut out = Vec::new();
    if let Some(add) = &row.add {
        out.push(("plus", "+", add));
    }
    if let Some((label, click)) = &row.button {
        let sym = if label == "×" { "xmark.circle" } else { "" };
        out.push((sym, if label == "×" { "×" } else { "·" }, click));
    }
    out
}

/// The sidebar: spaces, agent cards, background terminals, and a footer
/// of buttons. `to_hit` turns a row's click into the caller's hit; `none`
/// marks the sidebar itself (clicks there do nothing, but stay there).
/// Rows that don't fit scroll. Returns where every row shows: one that is
/// scrolled away has no height, at the edge it is behind.
pub fn sidebar<W: Clone, P: Clone, H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    rows: &[Row<W, P>],
    footer: &[(&str, H)],
    to_hit: &dyn Fn(&Click<W, P>) -> H,
    none: H,
    scroll: &mut Scroll,
) -> Vec<(usize, Rect)> {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, none);
    // On glass: a floating rounded panel, its rows a bit further in.
    let float = Painter::<H>::inset(area, px * 6);
    let rad = p.radius() * 3;
    let glass = p.glass_panel(float, rad);
    if !glass {
        p.fill(area, c.chrome);
        p.fill(
            Rect {
                x: (area.x + area.w).saturating_sub(px),
                w: px,
                ..area
            },
            c.line,
        );
    }
    let pad = if glass { cw + px * 6 } else { cw };
    let inner = Rect {
        x: area.x + pad / 2 + if glass { px * 3 } else { 0 },
        y: area.y + if glass { px * 6 } else { 0 },
        w: area
            .w
            .saturating_sub(pad + px + if glass { px * 6 } else { 0 }),
        h: area.h.saturating_sub(if glass { px * 12 } else { 0 }),
    };
    let cells = inner.w / cw;
    let foot_h = if footer.is_empty() { 0 } else { ch * 2 };
    // The rows move under this part; the footer stays.
    let view = Rect {
        x: area.x,
        y: inner.y,
        w: area.w,
        h: inner.h.saturating_sub(foot_h),
    };
    let head = (area.y + ch / 2).saturating_sub(view.y);
    let (places, all) = crate::sidebar::places(rows, ch);
    // A row that comes into view brings a little room with it.
    let to = scroll.to.and_then(|i| places.get(i));
    let to = to.map(|(y, h)| (y + head - (ch / 2).min(head), h + ch));
    scroll.fit(head + all + px * 4, view.h, to);
    let up = scroll.top.round() as usize;
    // Drawn where they would be unscrolled, moved up as a whole.
    let (was_clip, was_hover, was_shift) = (p.clip, p.hover, p.frame.shift());
    let shown = Rect {
        y: view.y + up,
        ..view
    };
    let inner_all = inner;
    let inner = Rect {
        y: shown.y,
        h: shown.h,
        ..inner
    };
    p.clip = Some(shown);
    p.hover = p.hover.filter(|(x, y)| view.contains(*x, *y));
    p.hover = p.hover.map(|(x, y)| (x, y + up as f64));
    let fade = p.frame.fade();
    p.frame
        .set_motion(fade, (was_shift.0, was_shift.1 - up as isize));
    let first_hit = p.hits.len();
    // Where each row was drawn (for drags: rows move, tabs drop on spaces).
    let mut drawn = Vec::new();
    for (i, (row, (at, h))) in rows.iter().zip(places).enumerate() {
        let y = view.y + head + at;
        let r = Rect {
            x: inner.x,
            y,
            w: inner.w,
            h,
        };
        let seen = cut(r, shown);
        let seen = Rect {
            y: seen.y - up,
            ..seen
        };
        drawn.push((i, seen));
        if seen.h == 0 {
            continue;
        }
        let ty = y + (h.saturating_sub(ch)) / 2;
        // Where a row's chevron was drawn (its click).
        let mut fold_at: Option<Rect> = None;
        match row.kind {
            Kind::Heading => {
                let hx = r.x + px * 8;
                let used = p.label(hx, y, h, &row.text, c.dim, Style::Heading, r.w);
                if !row.detail.is_empty() {
                    let color = if row.tone == Tone::Alert {
                        c.alert
                    } else {
                        c.dim
                    };
                    let x = hx + used + cw;
                    p.label(
                        x,
                        y,
                        h,
                        &row.detail,
                        color,
                        Style::Badge,
                        (r.x + r.w).saturating_sub(x + cw * 3),
                    );
                }
                if let Some((open, _)) = &row.fold {
                    // Its chevron where the others have their "+".
                    let (size, s) = (ch + ch / 4, p.symbol_px() * 3 / 4);
                    let cx = (r.x + r.w).saturating_sub((size + s) / 2);
                    let (sym, mark) = chevron(*open);
                    let color = if p.hovered(r) { c.fg } else { c.dim };
                    let cy = y + h.saturating_sub(s) / 2;
                    if !p.symbol(sym, cx, cy, s, color, crate::symbols::Weight::Semibold) {
                        p.text(cx, ty, mark, color, false, 1);
                    }
                }
                if let Some((label, click)) = &row.button {
                    if label == "+" {
                        let size = ch + ch / 4;
                        let bx = (r.x + r.w).saturating_sub(size);
                        let by = y + h.saturating_sub(size) / 2;
                        p.icon_button(bx, by, size, "plus", "+", c.dim, to_hit(click));
                        if let Some((text, click)) = &row.extra {
                            let bw = (text.chars().count() + 2) * cw;
                            let ex = bx.saturating_sub(bw + px * 4);
                            p.button(ex, y, h, text, c.dim, to_hit(click));
                        }
                    } else {
                        let bw = p.text_w(label, false) + 2 * cw;
                        let bx = (r.x + r.w).saturating_sub(bw);
                        p.button(bx, y, h, label, c.dim, to_hit(click));
                    }
                }
            }
            Kind::Agent => {
                // A helper's card sits in under the agent that started it,
                // a guide line on its left.
                let shift = (row.indent * cw * 2).min(r.w / 3);
                if shift > 0 {
                    p.fill(
                        Rect {
                            x: (r.x + shift).saturating_sub(cw),
                            y,
                            w: px,
                            h,
                        },
                        c.line,
                    );
                }
                let card = Rect {
                    x: r.x + shift,
                    y: y + ch / 8,
                    w: r.w.saturating_sub(shift),
                    h: h - ch / 4,
                };
                let state_color = c.tone(row.tone);
                let tint = match row.tone {
                    Tone::Alert => mix(c.chrome, c.alert, 0.18),
                    Tone::Working => mix(c.chrome, c.working, 0.07),
                    Tone::Done => mix(c.chrome, c.done, 0.10),
                    _ => c.selected,
                };
                let tint = if p.hovered(card) {
                    mix(tint, c.fg, 0.07)
                } else {
                    tint
                };
                let rad = p.radius() * 2;
                p.round(card, rad, tint);
                let l1 = card.y + ch / 4;
                let mark = mark_glyph(&row.mark, row.tone, p.tick);
                let x = card.x + cw;
                // The agent's logo when known; its state mark then moves
                // into the pill (the spinner while it works).
                let logo = crate::icons::find(if row.icon.is_empty() {
                    &row.text
                } else {
                    &row.icon
                });
                let pill_text = match logo {
                    Some(icon) => {
                        let s = p.icon_px();
                        let iy = l1 + ch.saturating_sub(s) / 2;
                        p.icon(x, iy, s, icon, c.fg);
                        if row.state.is_empty() {
                            String::new()
                        } else {
                            format!("{mark} {}", row.state)
                        }
                    }
                    None => {
                        p.text_in(inner, x, l1, &mark, state_color, true, 1);
                        row.state.clone()
                    }
                };
                let pill_left = if pill_text.is_empty() {
                    card.x + card.w
                } else {
                    p.pill(card.x + card.w - cw / 2, l1, &pill_text, state_color, tint)
                };
                // Pinned: a small pin before the state.
                let pill_left = if row.pinned {
                    let s = p.symbol_px().min(ch);
                    let px_ = pill_left.saturating_sub(s + cw / 2);
                    p.symbol(
                        "pin.fill",
                        px_,
                        l1 + ch.saturating_sub(s) / 2,
                        s,
                        c.tint,
                        crate::symbols::Weight::Regular,
                    );
                    px_
                } else {
                    pill_left
                };
                // A logo gets a little more room than a one-cell mark.
                let tx = if logo.is_some() {
                    x + 2 * cw + cw / 2
                } else {
                    x + 2 * cw
                };
                let room = (pill_left.saturating_sub(tx)) / cw;
                p.text_in(inner, tx, l1, &row.text, c.fg, true, room);
                p.text_in(
                    inner,
                    tx,
                    l1 + ch,
                    &row.detail,
                    c.dim,
                    false,
                    cells.saturating_sub(4),
                );
            }
            Kind::Space | Kind::Tab | Kind::Pane | Kind::Background | Kind::Tool => {
                // Finder's sidebar: an SF Symbol, the name, a dim detail;
                // the current row a rounded pill with its icon in the
                // accent color.
                let current = row.tone == Tone::Current;
                let placeholder = row.click.is_none() && row.kind != Kind::Space;
                let rad = p.radius();
                // Spaces are folders with a chevron; their terminals sit
                // one step in, along a thin guide line (Finder, Notes).
                let s = p.symbol_px();
                let chev = s * 3 / 4;
                let step = s + px * 6;
                let lead = if row.kind == Kind::Background {
                    0
                } else {
                    chev + px * 4
                };
                let base = r.x + px * 6 + lead;
                // Like a file manager: the deeper, the further right.
                // Terminals and panes keep room for a chevron of their own.
                let nested = matches!(row.kind, Kind::Tab | Kind::Pane);
                let mut x = base + row.indent * step + if nested { lead } else { 0 };
                // A terminal's pill starts at its own indent.
                let pill = if nested {
                    let left = x.saturating_sub(px * 6);
                    Rect {
                        x: left,
                        w: (r.x + r.w).saturating_sub(left),
                        ..r
                    }
                } else {
                    r
                };
                if nested && row.indent > 0 {
                    // The guide line runs under the parent's icon.
                    let parent = base
                        + (row.indent - 1) * step
                        + if row.kind == Kind::Pane { lead } else { 0 };
                    let gx = parent + s / 2;
                    p.fill(
                        Rect {
                            x: gx,
                            y: r.y,
                            w: px,
                            h: r.h,
                        },
                        mix(c.chrome, c.dim, 0.45),
                    );
                }
                if current {
                    p.round(pill, rad, c.selected);
                } else if row.click.is_some() && p.hovered(r) {
                    p.round(pill, rad, c.hover);
                }
                if let Some((open, _)) = &row.fold {
                    let cs = chev;
                    let cx = x.saturating_sub(cs + px * 4);
                    fold_at = Some(Rect {
                        x: cx.saturating_sub(px * 2),
                        w: cs + px * 6,
                        ..r
                    });
                    let cy = y + h.saturating_sub(cs) / 2;
                    let (sym, mark) = chevron(*open);
                    if !p.symbol(sym, cx, cy, cs, c.dim, crate::symbols::Weight::Semibold) {
                        p.text_in(inner, cx, ty, mark, c.dim, false, 1);
                    }
                }
                let mark = row.mark.trim();
                let machine = mark == "⇄";
                let agent_mark = !mark.is_empty() && !machine && mark != "›" && mark != "▸";
                if !placeholder {
                    let open = row.fold.as_ref().is_some_and(|(o, _)| *o);
                    let sym = match row.kind {
                        Kind::Space if row.asleep => "moon.zzz",
                        Kind::Space if machine => "server.rack",
                        Kind::Space if current || open => "folder.fill",
                        Kind::Space => "folder",
                        Kind::Tab if row.fold.is_some() => "rectangle.split.2x1",
                        _ if row.symbol.is_some() => row.symbol.unwrap_or_default(),
                        Kind::Tab | Kind::Pane => "terminal",
                        _ => "play.rectangle",
                    };
                    let sy = y + h.saturating_sub(s) / 2;
                    let tint = if current {
                        c.tint
                    } else if row.tone == Tone::Dim || row.kind == Kind::Background {
                        c.dim
                    } else {
                        mix(c.dim, c.fg, 0.35)
                    };
                    // A terminal shows what runs in it: an agent's or a
                    // program's logo, else the terminal symbol.
                    // A split tab shows the split symbol.
                    let logo = (nested && row.fold.is_none())
                        .then(|| crate::icons::find(&row.icon))
                        .flatten();
                    if let Some(icon) = logo {
                        let ls = p.icon_px().min(s + px * 2);
                        let ly = y + h.saturating_sub(ls) / 2;
                        p.icon(
                            x,
                            ly,
                            ls,
                            icon,
                            if current { c.fg } else { mix(c.dim, c.fg, 0.6) },
                        );
                    } else if !p.symbol(sym, x, sy, s, tint, crate::symbols::Weight::Regular) {
                        p.text_in(inner, x, ty, "•", tint, false, 1);
                    }
                    // An agent's state: a small colored badge on the icon
                    // (a spinner while it works).
                    if agent_mark {
                        let tone = crate::sidebar::mark_tone(mark);
                        let color = c.tone(tone);
                        let d = s * 9 / 20;
                        let badge = Rect {
                            x: x + s - d * 2 / 3,
                            y: sy + s - d * 2 / 3,
                            w: d,
                            h: d,
                        };
                        let ring = Painter::<H>::inset(badge, 0);
                        p.round(
                            Rect {
                                x: ring.x.saturating_sub(px),
                                y: ring.y.saturating_sub(px),
                                w: ring.w + 2 * px,
                                h: ring.h + 2 * px,
                            },
                            (d + 2 * px) / 2,
                            c.chrome,
                        );
                        p.round(badge, d / 2, color);
                    }
                    x += s + px * 8;
                }
                // Spaces and their tabs show names in the display face.
                let named = matches!(row.kind, Kind::Space | Kind::Tab);
                let style = match (current, named) {
                    (true, true) => Style::NameStrong,
                    (false, true) => Style::Name,
                    (true, false) => Style::Emphasis,
                    (false, false) => Style::Body,
                };
                let color = match row.kind {
                    _ if placeholder => c.dim,
                    Kind::Tab | Kind::Pane if !current => mix(c.dim, c.fg, 0.4),
                    _ if row.tone == Tone::Dim => c.dim,
                    _ => c.fg,
                };
                let mut right = (r.x + r.w).saturating_sub(px * 8);
                // A row's own buttons (+ a terminal in a space, × close it,
                // stop a background terminal) show under the mouse, in
                // place of the detail. Their hits are added below, after
                // the row's own (on top).
                let buttons = row_buttons(row);
                if !buttons.is_empty() && p.hovered(r) {
                    let bw = 3 * cw;
                    let first = (r.x + r.w).saturating_sub(bw * buttons.len());
                    p.label(x, y, h, &row.text, color, style, first.saturating_sub(x));
                    for (i, (sym, label, _)) in buttons.iter().enumerate() {
                        let bx = first + i * bw;
                        let over = p.hovered(Rect { x: bx, w: bw, ..r });
                        let tc = if over { c.fg } else { c.dim };
                        let s = p.symbol_px() * 4 / 5;
                        let sym = match (*sym, over) {
                            ("xmark.circle", true) => "xmark.circle.fill",
                            ("plus", true) => "plus.circle.fill",
                            (sym, _) => sym,
                        };
                        if !p.symbol(
                            sym,
                            bx + (bw - s) / 2,
                            y + h.saturating_sub(s) / 2,
                            s,
                            tc,
                            crate::symbols::Weight::Regular,
                        ) {
                            p.text(bx + cw, ty, label, tc, false, 1);
                        }
                    }
                } else {
                    // Pinned: a small pin at the end, like an agent's.
                    if row.pinned {
                        let ps = s * 3 / 4;
                        right = right.saturating_sub(ps);
                        let py = y + h.saturating_sub(ps) / 2;
                        let light = crate::symbols::Weight::Regular;
                        if !p.symbol("pin.fill", right, py, ps, c.tint, light) {
                            p.text(right, ty, "⚑", c.tint, false, 1);
                        }
                        right = right.saturating_sub(px * 6);
                    }
                    let dw = if row.detail.is_empty() {
                        0
                    } else {
                        p.label_w(&row.detail, Style::Caption)
                    };
                    let name_w = p.label_w(&row.text, style);
                    let room = right.saturating_sub(x);
                    if dw > 0 && name_w + dw + cw * 2 <= room {
                        p.label(x, y, h, &row.text, color, style, room);
                        p.label(right - dw, y, h, &row.detail, c.dim, Style::Caption, dw + 1);
                    } else {
                        p.label(x, y, h, &row.text, color, style, room);
                    }
                }
            }
        }
        if let Some(click) = &row.click {
            // Keep the heading's + button above the clickable activity label.
            let hit = if row.kind == Kind::Heading && row.button.is_some() {
                Rect {
                    w: r.w.saturating_sub(ch + ch / 4),
                    ..r
                }
            } else {
                r
            };
            p.hit(hit, to_hit(click));
        }
        if row.kind != Kind::Heading && row.kind != Kind::Agent {
            // The buttons are on top of their row.
            let buttons = row_buttons(row);
            let bw = 3 * cw;
            let first = (r.x + r.w).saturating_sub(bw * buttons.len());
            for (i, (_, _, click)) in buttons.iter().enumerate() {
                p.hit(
                    Rect {
                        x: first + i * bw,
                        w: bw,
                        ..r
                    },
                    to_hit(click),
                );
            }
        } else if let Some((label, click)) = &row.button
            && !(row.kind == Kind::Heading && label == "+")
        {
            let bw = (label.chars().count() + 2) * cw;
            let br = Rect {
                x: (r.x + r.w).saturating_sub(bw),
                w: bw,
                ..r
            };
            p.hit(br, to_hit(click));
        }
        // A chevron folds its row (on top of the row's own click).
        if let (Some((_, click)), Some(at)) = (&row.fold, fold_at) {
            p.hit(at, to_hit(click));
        }
    }
    p.frame.set_motion(fade, was_shift);
    (p.clip, p.hover) = (was_clip, was_hover);
    // Only what shows of a row takes clicks.
    let hits = p.hits.split_off(first_hit);
    let hits = hits.into_iter().map(|(r, h)| (cut(r, view), h));
    p.hits.extend(hits.filter(|(r, _)| r.w > 0 && r.h > 0));
    let edge = if glass { float } else { area };
    scroll_bar(p, edge, view, up, scroll.most);
    let inner = inner_all;
    if !footer.is_empty() {
        let fy = (inner.y + inner.h).saturating_sub(foot_h);
        if !glass {
            p.fill(
                Rect {
                    x: area.x,
                    y: fy,
                    w: area.w.saturating_sub(px),
                    h: px,
                },
                c.line,
            );
        }
        // Buttons with their labels when all fit; else just their
        // symbols (a narrow sidebar), and only what fits whole. The first
        // sits at the left, the others at the right edge (Settings in the
        // corner, like a macOS sidebar's footer).
        let right = inner.x + inner.w;
        let symbol_of = |label: &str| match label {
            "Go To" => Some("magnifyingglass"),
            "Settings" => Some("gearshape"),
            "Hide Sidebar" => Some("sidebar.left"),
            _ => None,
        };
        // Always just a symbol: its name is the tooltip-like label only.
        let symbol_only = |label: &str| label == "Hide Sidebar";
        let s = p.symbol_px();
        let full_w = |p: &Painter<H>, label: &str| {
            if symbol_only(label) {
                return s + cw * 2;
            }
            let lead = if symbol_of(label).is_some() {
                s + cw / 2
            } else {
                0
            };
            p.text_w(label, false) + 2 * cw + lead
        };
        let all: usize = footer.iter().map(|(l, _)| full_w(p, l)).sum();
        let compact = inner.x + all > right;
        let width_of = |p: &Painter<H>, label: &str| {
            if (compact || symbol_only(label)) && symbol_of(label).is_some() {
                s + cw * 2
            } else {
                full_w(p, label)
            }
        };
        // x of each button: the first from the left, the rest packed
        // against the right edge; one that would overlap is left out.
        let mut spots: Vec<Option<usize>> = vec![None; footer.len()];
        let mut left_end = inner.x;
        if let Some((label, _)) = footer.first() {
            let bw = width_of(p, label);
            if inner.x + bw <= right {
                spots[0] = Some(inner.x);
                left_end = inner.x + bw;
            }
        }
        let mut edge = right;
        for (i, (label, _)) in footer.iter().enumerate().skip(1).rev() {
            let bw = width_of(p, label);
            match edge.checked_sub(bw) {
                Some(x) if x >= left_end => {
                    spots[i] = Some(x);
                    edge = x;
                }
                _ => break,
            }
        }
        for ((label, h), spot) in footer.iter().zip(spots) {
            let Some(x) = spot else { continue };
            let symbol = symbol_of(label);
            let icon_only = (compact || symbol_only(label)) && symbol.is_some();
            let lead = if symbol.is_some() && !icon_only {
                s + cw / 2
            } else {
                0
            };
            let bw = width_of(p, label);
            let r = Rect {
                x,
                y: fy + ch / 2,
                w: bw,
                h: ch,
            };
            let over = p.hovered(r);
            if over {
                let (hc, rad) = (c.hover, p.radius());
                p.round(r, rad, hc);
            }
            let tint = if over { c.fg } else { c.dim };
            if let Some(sym) = symbol {
                p.symbol(
                    sym,
                    x + cw,
                    r.y + (ch - s) / 2,
                    s,
                    tint,
                    crate::symbols::Weight::Regular,
                );
            }
            if !icon_only {
                p.text(x + cw + lead, r.y, label, tint, false, 20);
            }
            p.hit(r, h.clone());
        }
    }
    drawn
}

/// The part of `r` inside `view`; empty at the nearest edge if there is
/// none.
fn cut(r: Rect, view: Rect) -> Rect {
    let part = |from: usize, len: usize, low: usize, room: usize| {
        let to = (from + len).clamp(low, low + room);
        let from = from.clamp(low, low + room);
        (from, to - from)
    };
    let (x, w) = part(r.x, r.w, view.x, view.w);
    let (y, h) = part(r.y, r.h, view.y, view.h);
    Rect { x, y, w, h }
}

/// A chevron's symbol and its text mark.
fn chevron(open: bool) -> (&'static str, &'static str) {
    match open {
        true => ("chevron.down", "▾"),
        false => ("chevron.right", "▸"),
    }
}

/// A thin bar at the right edge of `area` beside what `view` shows, `up`
/// of `most` pixels scrolled. Nothing when all of it fits.
fn scroll_bar<H: Clone>(p: &mut Painter<H>, area: Rect, view: Rect, up: usize, most: usize) {
    let (px, w) = (p.px(), p.px() * 3);
    let track = view.h.saturating_sub(px * 8);
    if most == 0 || track == 0 || area.w < w * 8 {
        return;
    }
    let h = (track * view.h / (view.h + most)).max(p.ch()).min(track);
    let bar = Rect {
        x: area.x + area.w - w - px * 2,
        y: view.y + px * 4 + (track - h) * up.min(most) / most,
        w,
        h,
    };
    let color = p.c.fg;
    p.round_alpha(bar, w / 2, color, 70);
}

/// Says what the button at `at` does, with its keys: a small card under it
/// (`tips::place`), inside `within`. Takes no clicks.
pub fn tooltip<H: Clone>(p: &mut Painter<H>, within: Rect, at: Rect, words: &str, keys: &str) {
    let (px, h) = (p.px(), p.ch() * 3 / 2);
    let pad = px * 8;
    let words_w = p.label_w(words, Style::Caption);
    let keys_w = match keys {
        "" => 0,
        _ => p.label_w(keys, Style::Caption) + pad,
    };
    let room = Painter::<H>::inset(within, px * 4);
    let w = (words_w + keys_w + pad * 2 + px).min(room.w);
    let Some(r) = crate::tips::place(room, at, w, h, px * 4) else {
        return;
    };
    let c = p.c;
    let (edge, fill) = (mix(c.bg, c.fg, 0.26), mix(c.bg, c.fg, 0.15));
    p.shadow(r, px * 6);
    p.ring(r, px * 6, px, edge, fill);
    let text = r.w.saturating_sub(pad * 2);
    let used = p.label(
        r.x + pad,
        r.y,
        h,
        words,
        mix(c.bg, c.fg, 0.9),
        Style::Caption,
        text,
    );
    if keys_w > 0 && used + keys_w <= text {
        p.label(
            r.x + pad + used + pad,
            r.y,
            h,
            keys,
            c.dim,
            Style::Caption,
            text,
        );
    }
}

pub const OPEN_HERE: &str = "Open a terminal here, or start an agent in this folder.";

/// The screen of a window or space with nothing open, like an empty
/// state in a macOS app: a large symbol, a title, a line of help, and
/// capsule buttons (the first one the default, in the accent color).
pub fn empty_screen<H: Clone>(
    p: &mut Painter<'_, '_, H>,
    area: Rect,
    text: &str,
    sub: &str,
    buttons: &[(&str, H)],
) {
    let c = p.c;
    let (ch, px) = (p.ch(), p.px());
    p.fill(area, c.bg);
    let white = c.on_tint;
    let big = ch * 3;
    let title_h = ch * 2;
    let sub_h = ch + ch / 2;
    let bh = ch + ch / 2;
    let room = area.w.saturating_sub(px * 24);
    let sub = wrap(p, sub, Style::Body, room);
    let widths: Vec<usize> = buttons
        .iter()
        .map(|(l, _)| (p.label_w(l, Style::Body) + px * 32).min(room))
        .collect();
    let total = widths.iter().sum::<usize>() + buttons.len().saturating_sub(1) * px * 10;
    // Without the room for a row they stand below each other.
    let column = total > room;
    let rows = if column { buttons.len().max(1) } else { 1 };
    let buttons_h = rows * bh + (rows - 1) * px * 8;
    let block = big + px * 16 + title_h + sub_h * sub.len() + px * 20 + buttons_h;
    let mut y = area.y + area.h.saturating_sub(block) / 2;
    let cx = area.x + area.w / 2;
    p.symbol(
        "terminal",
        cx.saturating_sub(big / 2),
        y,
        big,
        mix(c.bg, c.dim, 0.7),
        crate::symbols::Weight::Regular,
    );
    y += big + px * 16;
    let tw = p.label_w(text, Style::Large).min(area.w);
    p.label(
        cx.saturating_sub(tw / 2),
        y,
        title_h,
        text,
        c.fg,
        Style::Large,
        area.w,
    );
    y += title_h;
    for line in &sub {
        let sw = p.label_w(line, Style::Body).min(area.w);
        let x = cx.saturating_sub(sw / 2);
        p.label(x, y, sub_h, line, c.dim, Style::Body, area.w);
        y += sub_h;
    }
    y += px * 20;
    let mut x = cx.saturating_sub(total / 2);
    for (n, ((label, h), bw)) in buttons.iter().zip(widths).enumerate() {
        if column {
            x = cx.saturating_sub(bw / 2);
        }
        let b = Rect { x, y, w: bw, h: bh };
        let primary = n == 0;
        let over = p.hovered(b);
        let fill = match (primary, over) {
            (true, false) => c.tint,
            (true, true) => mix(c.tint, white, 0.15),
            (false, false) => mix(c.bg, c.fg, 0.1),
            (false, true) => mix(c.bg, c.fg, 0.17),
        };
        p.round(b, bh / 2, fill);
        let tc = if primary { white } else { c.fg };
        let inside = bw.saturating_sub(px * 32);
        p.label(x + px * 16, y, bh, label, tc, Style::Body, inside);
        p.hit(b, h.clone());
        match column {
            true => y += bh + px * 8,
            false => x += bw + px * 10,
        }
    }
}

/// Splits `text` into lines no wider than `max_w` px in `style`.
fn wrap<H: Clone>(p: &Painter<'_, '_, H>, text: &str, style: Style, max_w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let next = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && p.label_w(&next, style) > max_w {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = next;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The welcome / What's New sheet, centered in `area` (like macOS apps'
/// What's New): a big title, a symbol, title and sentence per item, and
/// buttons at the bottom (the first is the default). A click outside
/// gives `outside`.
pub fn notice<H: Clone>(
    p: &mut Painter<'_, '_, H>,
    area: Rect,
    n: &crate::notice::Notice,
    button: &dyn Fn(usize) -> H,
    outside: H,
    inside: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let w = (60 * cw).min(area.w.saturating_sub(4 * cw)).max(30 * cw);
    let pad = 3 * cw;
    let sym = ch * 2;
    let text_x = pad + sym + 2 * cw;
    let text_w = w.saturating_sub(text_x + pad);
    let line_h = ch + ch / 4;
    let items: Vec<Vec<String>> = n
        .items
        .iter()
        .map(|i| wrap(p, &i.text, Style::Body, text_w))
        .collect();
    let title_h = ch * 3;
    let sub_h = ch + ch / 2;
    let bh = ch * 2;
    let items_h: usize = items
        .iter()
        .map(|lines| line_h + lines.len() * line_h + ch)
        .sum();
    let h = (ch * 2 + title_h + sub_h + ch * 2 + items_h + ch + bh + ch * 2).min(area.h);
    let r = Rect {
        x: area.x + area.w.saturating_sub(w) / 2,
        y: area.y + area.h.saturating_sub(h) / 2,
        w,
        h,
    };
    p.hit(area, outside);
    p.fill_alpha(area, 0x000000, 90);
    let bg = mix(c.chrome, c.fg, 0.04);
    p.panel(r, bg);
    p.hit(r, inside);
    let mut y = r.y + ch * 2;
    let tw = p.label_w(&n.title, Style::Large).min(r.w);
    p.label(
        r.x + r.w.saturating_sub(tw) / 2,
        y,
        title_h,
        &n.title,
        c.fg,
        Style::Large,
        r.w,
    );
    y += title_h;
    let sw = p.label_w(&n.subtitle, Style::Body).min(r.w);
    p.label(
        r.x + r.w.saturating_sub(sw) / 2,
        y,
        sub_h,
        &n.subtitle,
        c.dim,
        Style::Body,
        r.w,
    );
    y += sub_h + ch * 2;
    for (item, lines) in n.items.iter().zip(&items) {
        if y + line_h > r.y + r.h.saturating_sub(bh + ch * 3) {
            break;
        }
        let name = crate::symbols::intern(&item.symbol);
        p.symbol(
            name,
            r.x + pad,
            y + px * 2,
            sym,
            c.tint,
            crate::symbols::Weight::Regular,
        );
        p.label(
            r.x + text_x,
            y,
            line_h,
            &item.title,
            c.fg,
            Style::NameStrong,
            text_w,
        );
        y += line_h;
        for line in lines {
            p.label(r.x + text_x, y, line_h, line, c.dim, Style::Body, text_w);
            y += line_h;
        }
        y += ch;
    }
    // Buttons: centered, the default one filled with the accent.
    let by = r.y + r.h - bh - ch * 3 / 2;
    let widths: Vec<usize> = n
        .buttons
        .iter()
        .map(|l| (p.label_w(l, Style::Body) + px * 40).max(14 * cw))
        .collect();
    let gap = px * 12;
    let total = widths.iter().sum::<usize>() + widths.len().saturating_sub(1) * gap;
    let mut x = r.x + r.w.saturating_sub(total) / 2;
    for (i, (label, bw)) in n.buttons.iter().zip(widths).enumerate() {
        let b = Rect {
            x,
            y: by,
            w: bw,
            h: bh,
        };
        let primary = i == 0;
        let over = p.hovered(b);
        let fill = match (primary, over) {
            (true, false) => c.tint,
            (true, true) => mix(c.tint, c.on_tint, 0.15),
            (false, false) => mix(bg, c.fg, 0.1),
            (false, true) => mix(bg, c.fg, 0.17),
        };
        p.round(b, bh / 2, fill);
        let lw = p.label_w(label, Style::Body);
        let tc = if primary { c.on_tint } else { c.fg };
        p.label(
            x + bw.saturating_sub(lw) / 2,
            by,
            bh,
            label,
            tc,
            Style::Body,
            bw,
        );
        p.hit(b, button(i));
        x += bw + gap;
    }
}

/// One tab of the tab row.
pub struct TabChip<'a> {
    pub title: &'a str,
    /// The tab's most urgent agent: its mark and tone.
    pub agent: Option<(&'a str, Tone)>,
    /// The logo of what runs in it (an agent or a known program).
    pub icon: Option<&'static crate::icons::Icon>,
    /// The symbol of one of Ringmaster's screens, when there is no logo.
    pub symbol: Option<&'static str>,
    pub current: bool,
    /// Drawn this many px off its place (sliding into it).
    pub shift: isize,
    /// Held by a drag (a copy follows the mouse): drawn faded.
    pub lifted: bool,
}

/// One agent in the usage bar.
pub struct UsageItem<'a> {
    pub name: &'a str,
    pub icon: Option<&'static crate::icons::Icon>,
    pub five_hour: Option<crate::usage::Limit>,
    pub week: Option<crate::usage::Limit>,
    /// What an agent without limits spent ("today $0.42 · 1.2M tok").
    pub spent: Option<String>,
    /// Shown instead of numbers (no data yet, and why).
    pub note: &'a str,
}

/// Color of a used share: calm, then working (70 %), then alert (90 %).
fn usage_color(c: &Colors, used: f64) -> u32 {
    if used >= 90.0 {
        c.alert
    } else if used >= 70.0 {
        c.working
    } else {
        c.done
    }
}

/// Cells one usage item takes (logo or name, then its windows or note).
fn item_cells(item: &UsageItem, bars: bool, resets: bool, meter: usize, now: i64) -> usize {
    let window = |l: &Option<crate::usage::Limit>| -> usize {
        let Some(l) = l.map(|l| l.at(now)) else {
            return 0;
        };
        let mut n = 3 + format!("{:.0}%", l.used).len() + 2;
        if bars {
            n += meter + 1;
        }
        if resets && let Some(at) = l.resets_at {
            n += crate::usage::until(at, now).chars().count() + 2;
        }
        n
    };
    let name = if item.icon.is_some() {
        3
    } else {
        item.name.chars().count() + 1
    };
    name + if let Some(s) = item
        .spent
        .as_ref()
        .filter(|_| item.five_hour.is_none() && item.week.is_none())
    {
        s.chars().count() + 3
    } else if item.five_hour.is_none() && item.week.is_none() {
        item.note.chars().count() + 3
    } else {
        window(&item.five_hour) + window(&item.week)
    }
}

/// The usage bar along the bottom: per agent its logo, then the 5-hour
/// and weekly limits (a meter when `bars`, the percent, and when it starts
/// over when `resets`). Items that don't fit are left out. A click
/// anywhere goes to `click`.
#[allow(clippy::too_many_arguments)]
pub fn usage_bar<H: Clone>(
    p: &mut Painter<H>,
    r: Rect,
    items: &[UsageItem],
    bars: bool,
    resets: bool,
    now: i64,
    click: H,
    item_hit: &dyn Fn(usize) -> Option<H>,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let strip = Painter::<H>::inset(r, px * 3);
    if !p.glass_panel(strip, strip.h / 2) {
        p.fill(r, c.chrome);
        p.fill(Rect { h: px, ..r }, c.line);
    }
    p.hit(r, click);
    let ty = r.y + r.h.saturating_sub(ch) / 2;
    let right = r.x + r.w;
    let meter = 6;
    // Less detail until every agent fits: the meters go first (reset
    // times, when asked for, say more than a meter), then reset times.
    let cells = |bars: bool, resets: bool| -> usize {
        items
            .iter()
            .map(|i| item_cells(i, bars, resets, meter, now) + 1)
            .sum::<usize>()
            + 1
    };
    let room = r.w / cw.max(1);
    let (bars, resets) = [
        (bars, resets),
        (false, resets),
        (bars, false),
        (false, false),
    ]
    .into_iter()
    .find(|&(b, rs)| cells(b, rs) <= room)
    .unwrap_or((false, false));
    let mut x = r.x + cw;
    for (n, item) in items.iter().enumerate() {
        let start = x;
        // Its own click area (e.g. "connect"), on top of the bar's.
        if let Some(h) = item_hit(n) {
            let w = item_cells(item, bars, resets, meter, now) * cw;
            p.hit(Rect { x: start, w, ..r }, h);
        }
        // Drawn whole or not at all.
        if x + item_cells(item, bars, resets, meter, now) * cw > right {
            break;
        }
        match item.icon {
            Some(icon) => {
                let s = p.icon_px();
                p.icon(x, r.y + r.h.saturating_sub(s) / 2, s, icon, c.fg);
                x += 3 * cw;
            }
            None => {
                x += (p.text(x, ty, item.name, c.fg, true, item.name.chars().count()) + 1) * cw;
            }
        }
        if item.five_hour.is_none() && item.week.is_none() {
            let (text, color) = match &item.spent {
                Some(s) => (s.as_str(), c.fg),
                None => (item.note, c.dim),
            };
            let n = text.chars().count();
            p.text(x, ty, text, color, false, n);
            x += (n + 3) * cw;
            continue;
        }
        for (label, l) in [("5h", item.five_hour), ("wk", item.week)] {
            let Some(l) = l.map(|l| l.at(now)) else {
                continue;
            };
            let color = usage_color(&c, l.used);
            p.text(x, ty, label, c.dim, false, 2);
            x += 3 * cw;
            if bars {
                let h = (ch / 3).max(px * 3);
                let track = Rect {
                    x,
                    y: r.y + r.h.saturating_sub(h) / 2,
                    w: meter * cw,
                    h,
                };
                // A capsule gauge, like macOS's level indicators.
                // On solid chrome (no glass, the CPU renderer) a faint
                // track disappears: twice as strong there.
                let strength = if p.glass { 0.14 } else { 0.28 };
                p.round(track, h / 2, mix(c.chrome, c.fg, strength));
                let filled = (track.w as f64 * l.used / 100.0).round() as usize;
                if filled > 0 {
                    p.round(
                        Rect {
                            w: filled.clamp(h, track.w),
                            ..track
                        },
                        h / 2,
                        color,
                    );
                }
                x += (meter + 1) * cw;
            }
            let pct = format!("{:.0}%", l.used);
            x += p.text(x, ty, &pct, color, true, pct.len()) * cw;
            if resets && let Some(at) = l.resets_at {
                let t = format!("↻{}", crate::usage::until(at, now));
                x += cw + p.text(x + cw, ty, &t, c.dim, false, t.chars().count()) * cw;
            }
            x += 2 * cw;
        }
        x += cw;
    }
}

const POPUP_MIN_COLS: usize = 40;
const POPUP_MAX_COLS: usize = 52;

/// A menu Ringmaster draws (the "+" menu): hangs from `anchor` (its top right
/// corner, kept inside `area`). Rows run `row_hit(i)`; anywhere else
/// closes it (`outside`).
#[allow(clippy::too_many_arguments)]
pub fn popup<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    entries: &[crate::popup::Entry],
    anchor: (usize, usize),
    from_left: bool,
    selected: Option<usize>,
    row_hit: &dyn Fn(usize) -> H,
    remove_hit: &dyn Fn(usize) -> H,
    edit_hit: &dyn Fn(usize) -> H,
    outside: H,
    inside: H,
) {
    use crate::popup::Kind;
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    // A macOS menu: 22 pt rows, 6 pt padding, rounded highlight inset by
    // 5 pt, a column for icons, shortcuts and details at the right.
    let item_h = ch + ch / 4;
    let head_h = ch + ch / 8;
    let sep_h = px * 9;
    let pad = px * 6;
    let inner = px * 10;
    let height = |e: &crate::popup::Entry| match e.kind {
        Kind::Item => item_h,
        Kind::Heading | Kind::Hint => head_h,
        Kind::Separator => sep_h,
    };
    let icon_s = p.icon_px();
    let lead = if entries
        .iter()
        .any(|e| e.icon.is_some() || e.symbol.is_some())
    {
        icon_s + px * 8
    } else {
        0
    };
    let x_w = item_h;
    let want = entries
        .iter()
        .map(|e| match e.kind {
            Kind::Item => {
                // Details (a command, a folder) never widen the menu: they
                // are cut with … in the room the menu has.
                let keys = p.label_w(&e.keys, Style::Body);
                lead + p.label_w(&e.label, Style::Body)
                    + if keys > 0 { keys + cw * 3 } else { 0 }
                    + if e.remove.is_some() { x_w } else { 0 }
                    + if e.edit.is_some() { x_w } else { 0 }
            }
            Kind::Heading => p.label_w(&e.label, Style::Heading),
            Kind::Hint => p.label_w(&e.label, Style::Caption),
            Kind::Separator => 0,
        })
        .max()
        .unwrap_or(0);
    // A fixed width like a macOS menu: 40 cells, more only for a long
    // label (at most 52), never wider than the window.
    let w = (want + 2 * (pad + inner) + cw * 12)
        .clamp(cw * POPUP_MIN_COLS, cw * POPUP_MAX_COLS)
        .min(area.w.saturating_sub(2 * cw));
    let h = entries.iter().map(height).sum::<usize>() + 2 * pad;
    let left = if from_left {
        anchor.0
    } else {
        anchor.0.saturating_sub(w)
    };
    let x = left.clamp(
        area.x + cw / 2,
        (area.x + area.w).saturating_sub(w + cw / 2).max(area.x),
    );
    let y = anchor
        .1
        .min((area.y + area.h).saturating_sub(h + cw / 2))
        .max(area.y);
    let r = Rect { x, y, w, h };
    p.hit(area, outside);
    let bg = mix(c.chrome, c.fg, 0.05);
    p.panel(r, bg);
    p.hit(r, inside);
    let white = 0xffffff;
    let mut ry = r.y + pad;
    for (i, e) in entries.iter().enumerate() {
        let eh = height(e);
        let row = Rect {
            x: r.x + pad,
            y: ry,
            w: r.w.saturating_sub(2 * pad),
            h: eh,
        };
        let tx = row.x + inner;
        let text_right = row.x + row.w - inner;
        match e.kind {
            Kind::Separator => {
                p.fill(
                    Rect {
                        x: tx,
                        y: ry + eh / 2,
                        w: row.w.saturating_sub(2 * inner),
                        h: px,
                    },
                    mix(bg, c.fg, 0.14),
                );
            }
            Kind::Heading => {
                p.label(tx, ry, eh, &e.label, c.dim, Style::Heading, row.w);
            }
            Kind::Hint => {
                let faint = mix(bg, c.dim, 0.8);
                let room = text_right - tx;
                p.label(tx, ry, eh, &e.label, faint, Style::Caption, room);
            }
            Kind::Item => {
                let pickable = e.enabled && e.action.is_some();
                let lit = pickable && (selected == Some(i) || p.hovered(row));
                // The highlight is the system accent, its text white.
                if lit {
                    let rad = p.radius();
                    p.round(row, rad, c.tint);
                }
                let (color, second) = match (pickable, lit) {
                    (_, true) => (c.on_tint, mix(c.tint, c.on_tint, 0.8)),
                    (true, false) => (c.fg, c.dim),
                    (false, false) => (c.dim, mix(bg, c.dim, 0.7)),
                };
                let mut x = tx;
                let iy = ry + eh.saturating_sub(icon_s) / 2;
                if let Some(icon) = e.icon {
                    p.icon(x, iy, icon_s, icon, color);
                    if !pickable {
                        // Not installed: a fainter logo.
                        p.fill_alpha(
                            Rect {
                                x,
                                y: iy,
                                w: icon_s,
                                h: icon_s,
                            },
                            bg,
                            150,
                        );
                    }
                } else if let Some(sym) = e.symbol {
                    let s = p.symbol_px();
                    let sy = ry + eh.saturating_sub(s) / 2;
                    p.symbol(
                        sym,
                        x + (icon_s - s.min(icon_s)) / 2,
                        sy,
                        s,
                        color,
                        crate::symbols::Weight::Regular,
                    );
                }
                x += lead;
                let remove = e.remove.is_some() && pickable;
                let edit = e.edit.is_some() && pickable;
                let mut right = text_right;
                if remove {
                    right = right.saturating_sub(x_w);
                }
                if edit {
                    right = right.saturating_sub(x_w);
                }
                if !e.keys.is_empty() {
                    let kw = p.label_w(&e.keys, Style::Body);
                    p.label(
                        right.saturating_sub(kw),
                        ry,
                        eh,
                        &e.keys,
                        second,
                        Style::Body,
                        kw + 1,
                    );
                    right = right.saturating_sub(kw + cw * 2);
                }
                // The name first; a detail that gets a few letters says
                // nothing.
                let name_w = p.label_w(&e.label, Style::Body) + cw * 2;
                let want = p.label_w(&e.detail, Style::Caption);
                let dw = want.min(right.saturating_sub(x + name_w));
                if dw > 0 && dw >= want.min(cw * 6) {
                    p.label(
                        right.saturating_sub(dw),
                        ry,
                        eh,
                        &e.detail,
                        second,
                        Style::Caption,
                        dw,
                    );
                    right = right.saturating_sub(dw + cw * 2);
                }
                p.label(
                    x,
                    ry,
                    eh,
                    &e.label,
                    color,
                    Style::Body,
                    right.saturating_sub(x),
                );
                if pickable {
                    p.hit(row, row_hit(i));
                }
                // The × to delete: on the lit row; red under the mouse.
                // Its hit comes after the row's, so it wins there.
                if remove && lit {
                    let bx = Rect {
                        x: text_right + inner - x_w,
                        y: row.y + px * 2,
                        w: x_w - px * 2,
                        h: eh.saturating_sub(px * 4),
                    };
                    let over = p.hovered(bx);
                    if over {
                        let rad = p.radius();
                        p.round(bx, rad, c.alert);
                    }
                    let s = p.symbol_px() * 4 / 5;
                    if !p.symbol(
                        "xmark",
                        bx.x + (bx.w - s) / 2,
                        bx.y + (bx.h - s) / 2,
                        s,
                        white,
                        crate::symbols::Weight::Medium,
                    ) {
                        p.label(bx.x + bx.w / 3, bx.y, bx.h, "×", white, Style::Body, bx.w);
                    }
                    p.hit(bx, remove_hit(i));
                }
                // The pencil to edit, left of the ×.
                if edit && lit {
                    let shift = if remove { x_w } else { 0 };
                    let bx = Rect {
                        x: text_right + inner - x_w - shift,
                        y: row.y + px * 2,
                        w: x_w - px * 2,
                        h: eh.saturating_sub(px * 4),
                    };
                    if p.hovered(bx) {
                        let rad = p.radius();
                        let wash = mix(c.tint, white, 0.25);
                        p.round(bx, rad, wash);
                    }
                    let s = p.symbol_px() * 4 / 5;
                    if !p.symbol(
                        e.edit_symbol,
                        bx.x + (bx.w - s) / 2,
                        bx.y + (bx.h - s) / 2,
                        s,
                        white,
                        crate::symbols::Weight::Medium,
                    ) {
                        p.label(bx.x + bx.w / 4, bx.y, bx.h, "✎", white, Style::Body, bx.w);
                    }
                    p.hit(bx, edit_hit(i));
                }
            }
        }
        ry += eh;
    }
}

/// Byte ranges of `text` in lines at most `room` px wide: broken after
/// the last space that fits, else mid-word. Never empty.
pub fn wrap_text<H: Clone>(p: &Painter<H>, text: &str, room: usize) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let ends: Vec<usize> = text[start..]
            .char_indices()
            .map(|(i, c)| start + i + c.len_utf8())
            .collect();
        // The longest piece that fits (widths only grow), at least a char.
        let (mut lo, mut hi) = (0, ends.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if p.text_w(&text[start..ends[mid]], false) <= room {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut end = ends[lo];
        if end < text.len()
            && let Some(sp) = text[start..end].rfind(' ')
            && sp > 0
        {
            end = start + sp + 1;
        }
        lines.push((start, end));
        start = end;
    }
    if lines.is_empty() {
        lines.push((0, 0));
    }
    lines
}

/// A form's text field: its box, the text, a hint when empty, and a caret
/// when focused. `lines` > 1 wraps the text over up to that many lines
/// (the ones around the caret); one line scrolls to keep the caret in
/// view. Returns the box.
#[allow(clippy::too_many_arguments)]
fn form_text_field<H: Clone>(
    p: &mut Painter<H>,
    bg: u32,
    x: usize,
    y: usize,
    w: usize,
    field: &crate::palette::Palette,
    focused: bool,
    hint: &str,
    lines: usize,
) -> Rect {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let lines = lines.max(1);
    let bx = Rect {
        x,
        y: y + ch / 4,
        w,
        h: ch * lines + ch / 2,
    };
    let edge = if focused { c.tint } else { mix(bg, c.fg, 0.2) };
    let t = if focused { px * 2 } else { px };
    let rad = p.radius();
    p.ring(bx, rad, t, edge, mix(c.bg, c.fg, 0.03));
    let tx = bx.x + cw;
    let room = w.saturating_sub(cw * 2);
    let text = &field.query;
    let cursor = field.cursor.min(text.len());
    let top = bx.y + ch / 4;
    if text.is_empty() {
        let tone = if focused { mix(bg, c.dim, 0.6) } else { c.dim };
        p.text(tx, top, hint, tone, false, room / cw.max(1));
    }
    // Which piece of the text shows on each line, and where the caret is.
    let mut caret = (tx, top);
    if lines > 1 {
        let all = wrap_text(p, text, room);
        // The caret's line: a cursor at a break starts the next line.
        let at = all
            .iter()
            .rposition(|(s, _)| *s <= cursor && (*s < cursor || *s == 0 || cursor < text.len()))
            .unwrap_or(0);
        let first = (at + 1).saturating_sub(lines);
        for (row, (s, e)) in all.iter().enumerate().skip(first).take(lines) {
            let ly = top + (row - first) * ch;
            let piece = &text[*s..*e];
            p.text(tx, ly, piece, c.fg, false, piece.chars().count());
            if row == at {
                caret = (tx + p.text_w(&text[*s..cursor.max(*s)], false), ly);
            }
        }
    } else {
        // Scroll so the caret stays in the box: start at the first
        // character from which the text up to the caret fits.
        let starts: Vec<usize> = text[..cursor].char_indices().map(|(i, _)| i).collect();
        let skip = starts.partition_point(|&st| p.text_w(&text[st..cursor], false) > room);
        let from = starts.get(skip).copied().unwrap_or(cursor);
        let rest = &text[from..];
        let ends: Vec<usize> = rest.char_indices().map(|(i, c)| i + c.len_utf8()).collect();
        let n = ends.partition_point(|&e| p.text_w(&rest[..e], false) <= room);
        let shown = if n == 0 { "" } else { &rest[..ends[n - 1]] };
        p.text(tx, top, shown, c.fg, false, n);
        caret = (tx + p.text_w(&text[from..cursor.max(from)], false), top);
    }
    if focused {
        p.fill(
            Rect {
                x: caret.0,
                y: caret.1,
                w: px * 2,
                h: ch,
            },
            c.accent,
        );
    }
    bx
}

/// What a click in the New Space window does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FormHit {
    Focus(crate::spaceform::Field),
    Step(crate::spaceform::Field, i32),
    /// The folder's "Choose…" button.
    Choose,
    /// One of the folder's repositories: in or out, or only shown.
    Repo(usize),
    RepoAt(usize),
}

/// The repositories of a folder in one line, those that take part filled.
/// What doesn't fit is left out from the start, so that the one the keys
/// are `at` is there; "‹" and "›" say that there are more.
fn repo_chips<H: Clone>(
    p: &mut Painter<H>,
    room: Rect,
    bg: u32,
    repos: &[(std::path::PathBuf, bool)],
    at: Option<usize>,
    hit: &dyn Fn(FormHit) -> H,
) {
    let (cw, px, rad) = (p.cw(), p.px(), p.radius());
    let names: Vec<String> = repos.iter().map(|r| r.0.display().to_string()).collect();
    let width = |p: &Painter<H>, i: usize| p.text_w(&names[i], repos[i].1) + 2 * cw;
    let gap = cw / 2;
    let more = 2 * cw;
    let inner = room.w.saturating_sub(2 * more);
    let last = at.unwrap_or(0).min(repos.len().saturating_sub(1));
    let (mut first, mut used) = (last, width(p, last));
    while first > 0 && used + gap + width(p, first - 1) <= inner {
        first -= 1;
        used += gap + width(p, first);
    }
    let all: usize = (0..repos.len()).map(|i| width(p, i) + gap).sum();
    let fits = all <= room.w + gap;
    let mut x = room.x + if fits { 0 } else { more };
    let end = room.x + room.w - if fits { 0 } else { more };
    let ty = room.y + (room.h - p.ch()) / 2;
    if !fits && first > 0 {
        let r = Rect { w: more, ..room };
        p.text(r.x, ty, "‹", p.c.dim, true, 1);
        p.hit(r, hit(FormHit::RepoAt(first - 1)));
    }
    for i in first..repos.len() {
        let w = width(p, i);
        if x + w > end && i > first {
            let r = Rect {
                x: end,
                w: more,
                ..room
            };
            p.text(end + cw / 2, ty, "›", p.c.dim, true, 1);
            p.hit(r, hit(FormHit::RepoAt(i)));
            break;
        }
        let r = Rect {
            x,
            w: w.min(end.saturating_sub(x)),
            ..room
        };
        let (on, tint, fg) = (repos[i].1, p.c.tint, p.c.fg);
        if at == Some(i) {
            p.round(r, rad, fg);
        } else {
            p.round(r, rad, if on { tint } else { mix(bg, fg, 0.25) });
        }
        let inside = Rect {
            x: r.x + px,
            y: r.y + px,
            w: r.w.saturating_sub(2 * px),
            h: r.h.saturating_sub(2 * px),
        };
        p.round(inside, rad.saturating_sub(px), if on { tint } else { bg });
        let color = if on { p.c.on_tint } else { p.c.dim };
        p.text(r.x + cw, ty, &names[i], color, on, (r.w - cw) / cw);
        p.hit(r, hit(FormHit::Repo(i)));
        x += w + gap;
    }
}

/// The New Space window, centered in `area`. Buttons (Empty Space,
/// Cancel, Create) come back as `FormHit::Focus` of their field; the
/// window runs a button when it gets a click on it.
pub fn space_form<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    f: &crate::spaceform::SpaceForm,
    hit: &dyn Fn(FormHit) -> H,
    outside: H,
    inside: H,
) {
    use crate::spaceform::{Field, LAYOUTS};
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let rows: Vec<Field> = [
        Field::Name,
        Field::Folder,
        Field::Recent,
        Field::Worktree,
        Field::Branch,
        Field::Start,
        Field::Only,
        Field::Repos,
        Field::Agent,
        Field::Layout,
        Field::Tabs,
        Field::Every,
        Field::Save,
    ]
    .into_iter()
    .filter(|r| f.shows(*r))
    .collect();
    let n = rows.len() + usize::from(f.work.is_some());
    let row_h = (area.h.saturating_sub(ch * 10) / n).clamp(ch + ch / 2, ch * 2);
    let cells = 64.min(area.w / cw.max(1)).max(30);
    let w = cells * cw;
    let h = ch * 3 + n * row_h + ch * 2 + ch * 3 + ch;
    let r = Rect {
        x: area.x + area.w.saturating_sub(w) / 2,
        y: area.y + area.h.saturating_sub(h) / 3,
        w,
        h,
    };
    p.hit(area, outside);
    p.fill_alpha(area, 0x000000, 90);
    let bg = mix(c.chrome, c.fg, 0.04);
    p.panel(r, bg);
    p.hit(r, inside);
    p.label(
        r.x + 2 * cw,
        r.y + ch / 2,
        ch * 2,
        if f.worktree {
            "New Worktree"
        } else {
            "New Space"
        },
        c.fg,
        Style::Title,
        r.w,
    );
    let label_w = 16 * cw;
    let cx = r.x + 2 * cw + label_w;
    let cwide = r.w.saturating_sub(label_w + 4 * cw);
    let mut y = r.y + ch * 3;
    let text_field =
        |p: &mut Painter<H>,
         x: usize,
         y: usize,
         w: usize,
         field: &crate::palette::Palette,
         focused: bool,
         hint: &str| { form_text_field(p, bg, x, y, w, field, focused, hint, 1) };
    // ‹ value › with clickable arrows.
    let choice = |p: &mut Painter<H>,
                  y: usize,
                  field: Field,
                  value: &str,
                  icon: Option<&'static crate::icons::Icon>,
                  focused: bool| {
        let ty = y + (row_h - ch) / 2;
        let left = Rect {
            x: cx,
            y,
            w: 2 * cw,
            h: row_h,
        };
        let color = if focused { c.fg } else { c.dim };
        p.text(cx, ty, "‹", color, true, 1);
        p.hit(left, hit(FormHit::Step(field, -1)));
        let mut x = cx + 2 * cw;
        if let Some(icon) = icon {
            let s = p.icon_px();
            p.icon(x, y + (row_h - s) / 2, s, icon, c.fg);
            x += s + cw / 2 + cw / 4;
        }
        let n = value.chars().count();
        p.text(x, ty, value, c.fg, focused, n);
        x += p.text_w(value, focused) + cw;
        p.text(x, ty, "›", color, true, 1);
        p.hit(
            Rect {
                x,
                y,
                w: 2 * cw,
                h: row_h,
            },
            hit(FormHit::Step(field, 1)),
        );
        x + 2 * cw
    };
    if let Some(work) = &f.work {
        p.text(r.x + 2 * cw, y + (row_h - ch) / 2, "For", c.dim, false, 15);
        p.label(cx, y, row_h, &work.label, c.fg, Style::Emphasis, cwide);
        y += row_h;
    }
    for row in &rows {
        let focused = f.focus == *row;
        let ty = y + (row_h - ch) / 2;
        let line = Rect {
            x: r.x + px * 3,
            y,
            w: r.w.saturating_sub(px * 6),
            h: row_h,
        };
        if focused {
            let rad = p.radius();
            p.round(line, rad, mix(bg, c.fg, 0.05));
        }
        p.hit(line, hit(FormHit::Focus(*row)));
        let label = match row {
            Field::Name => "Name",
            Field::Folder => "Folder",
            Field::Agent => "Agent",
            Field::Layout => "Panes",
            Field::Tabs => "Tabs",
            Field::Recent => "Recent",
            Field::Worktree => "New worktree",
            Field::Branch => "Branch",
            Field::Start => "Start from",
            Field::Only => "Only folders",
            Field::Repos => "Repositories",
            Field::Every => "Agent runs in",
            Field::Save => "Save as preset",
            _ => "",
        };
        p.text(
            r.x + 2 * cw,
            ty,
            label,
            if focused { c.fg } else { c.dim },
            false,
            15,
        );
        match row {
            Field::Name => {
                let hint = format!("{} (folder name)", f.name());
                text_field(p, cx, y, cwide, &f.name, focused, &hint);
            }
            Field::Branch => {
                text_field(p, cx, y, cwide, &f.branch, focused, &f.branch_hint());
            }
            Field::Start | Field::Only => {
                let (text, hint, steps) = match row {
                    Field::Start => (&f.start, "HEAD, main, origin/main or commit", true),
                    _ => (&f.only, "blank: all, or web, docs/api", !f.sets.is_empty()),
                };
                let buttons = if steps { 6 * cw } else { 0 };
                let w = cwide.saturating_sub(buttons);
                text_field(p, cx, y, w, text, focused, hint);
                let arrows = [(cw, "‹", -1), (4 * cw, "›", 1)];
                for (offset, label, delta) in arrows.into_iter().filter(|_| steps) {
                    let b = Rect {
                        x: cx + cwide.saturating_sub(buttons) + offset,
                        y,
                        w: 2 * cw,
                        h: row_h,
                    };
                    p.label(b.x, b.y, b.h, label, c.fg, Style::Body, b.w);
                    p.hit(b, hit(FormHit::Step(*row, delta)));
                }
            }
            Field::Folder => {
                let bw = 10 * cw;
                text_field(
                    p,
                    cx,
                    y,
                    cwide.saturating_sub(bw + cw),
                    &f.folder,
                    focused,
                    "~/path",
                );
                let b = Rect {
                    x: cx + cwide - bw + px * 8,
                    y: y + ch / 4,
                    w: bw - px * 8,
                    h: ch + ch / 2,
                };
                let fill = if p.hovered(b) {
                    mix(bg, c.fg, 0.17)
                } else {
                    mix(bg, c.fg, 0.1)
                };
                p.round(b, b.h / 2, fill);
                let tw = p.label_w("Choose…", Style::Body);
                p.label(
                    b.x + b.w.saturating_sub(tw) / 2,
                    b.y,
                    b.h,
                    "Choose…",
                    c.fg,
                    Style::Body,
                    b.w,
                );
                p.hit(b, hit(FormHit::Choose));
            }
            Field::Agent => {
                let (name, cmd) = &f.agents[f.agent];
                choice(p, y, *row, name, crate::icons::find(cmd), focused);
            }
            Field::Layout => {
                let (name, n, split) = LAYOUTS[f.layout];
                let end = choice(p, y, *row, name, None, focused);
                // A small picture of the panes.
                let (pw, ph) = (5 * cw, ch);
                let pr = Rect {
                    x: end + cw,
                    y: y + (row_h - ph) / 2,
                    w: pw,
                    h: ph,
                };
                p.outline(pr, px, c.dim);
                for i in 1..n {
                    let line = if split == "down" {
                        Rect {
                            y: pr.y + pr.h * i / n,
                            h: px,
                            ..pr
                        }
                    } else {
                        Rect {
                            x: pr.x + pr.w * i / n,
                            w: px,
                            ..pr
                        }
                    };
                    p.fill(line, c.dim);
                }
            }
            Field::Repos => {
                let room = Rect {
                    x: cx,
                    y: y + (row_h - ch * 5 / 4) / 2,
                    w: cwide,
                    h: ch * 5 / 4,
                };
                let at = focused.then_some(f.repo_at);
                repo_chips(p, room, bg, &f.repos, at, hit);
            }
            Field::Every => {
                let v = if f.every {
                    "every pane"
                } else {
                    "the first pane"
                };
                choice(p, y, *row, v, None, focused);
            }
            Field::Recent => {
                // Typed or chosen elsewhere: no recent folder is shown.
                let v = match f.recent_at {
                    Some(i) if f.recent[i] == f.folder.query => f.recent[i].as_str(),
                    _ => "Choose a recent folder",
                };
                // Long paths keep their end (the folder's own name).
                let room = cwide.saturating_sub(5 * cw) / cw.max(1);
                let n = v.chars().count();
                let shown = if n > room && room > 1 {
                    let tail: String = v.chars().skip(n - (room - 1)).collect();
                    format!("…{tail}")
                } else {
                    v.to_string()
                };
                choice(p, y, *row, &shown, None, focused);
            }
            Field::Tabs => {
                let v = if f.tabs == 1 {
                    "1 tab".to_string()
                } else {
                    format!("{} tabs", f.tabs)
                };
                choice(p, y, *row, &v, None, focused);
            }
            Field::Worktree => {
                let sw = Rect {
                    x: cx,
                    y: y + (row_h - ch) / 2,
                    w: ch * 2 - ch / 4,
                    h: ch,
                };
                p.switch(sw, f.worktree);
                p.hit(sw, hit(FormHit::Step(Field::Worktree, 1)));
                let note = if f.worktree {
                    "isolated checkout; the original folder stays intact"
                } else {
                    ""
                };
                let room = cwide.saturating_sub(sw.w + cw) / cw;
                p.text(sw.x + sw.w + cw, ty, note, c.dim, false, room);
            }
            Field::Save => {
                let sw = Rect {
                    x: cx,
                    y: y + (row_h - ch) / 2,
                    w: ch * 2 - ch / 4,
                    h: ch,
                };
                p.switch(sw, f.save);
                p.hit(sw, hit(FormHit::Step(Field::Save, 1)));
                let note = if f.save {
                    "also in the + menu and open_space:<name>"
                } else {
                    ""
                };
                p.text(sw.x + sw.w + cw, ty, note, c.dim, false, cwide / cw);
            }
            _ => {}
        }
        y += row_h;
    }
    // What's wrong, if Create can't work.
    if let Some(problem) = f.problem() {
        p.text(cx, y + ch / 2, &problem, c.alert, false, cwide / cw);
    }
    y += ch * 2;
    // Buttons: Empty Space at the left; Cancel and Create at the right.
    // macOS push buttons: 28 pt capsules, the default one in the accent.
    let bh = ch + ch / 2;
    let width = |p: &Painter<H>, label: &str| p.label_w(label, Style::Body) + px * 36;
    let button = |p: &mut Painter<H>, x: usize, label: &str, field: Field, primary: bool| {
        let b = Rect {
            x,
            y,
            w: width(p, label),
            h: bh,
        };
        let fill = if primary { c.tint } else { mix(bg, c.fg, 0.1) };
        let fill = if p.hovered(b) {
            mix(fill, c.fg, 0.12)
        } else {
            fill
        };
        if f.focus == field {
            p.ring(b, b.h / 2, px * 2, c.fg, fill);
        } else {
            p.round(b, b.h / 2, fill);
        }
        let tc = if primary { c.on_tint } else { c.fg };
        let style = if primary {
            Style::Emphasis
        } else {
            Style::Body
        };
        let tw = p.label_w(label, style);
        p.label(b.x + (b.w - tw) / 2, y, bh, label, tc, style, b.w);
        p.hit(b, hit(FormHit::Focus(field)));
        b
    };
    button(p, r.x + 2 * cw, "Empty Space", Field::Empty, false);
    let create_w = width(p, "Create");
    let cancel_w = width(p, "Cancel");
    let right = r.x + r.w - 2 * cw;
    button(p, right - create_w, "Create", Field::Create, true);
    button(
        p,
        right - create_w - px * 10 - cancel_w,
        "Cancel",
        Field::Cancel,
        false,
    );
    p.label(
        r.x + 2 * cw,
        y + bh + ch / 4,
        ch + ch / 2,
        "Tab next\u{2003} ←→ change\u{2003} ↵ create\u{2003} esc cancel",
        mix(bg, c.dim, 0.8),
        Style::Caption,
        r.w,
    );
}

/// A pane's search, for the find bar.
pub struct FindView<'a> {
    pub query: &'a str,
    pub cursor: usize,
    /// The current match (1-based; 0 = none) and how many there are.
    pub pos: usize,
    pub total: usize,
    /// The pane has the keyboard: the field shows its caret.
    pub focused: bool,
}

/// What a click on the find bar does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FindHit {
    /// ↑: an older match.
    Older,
    /// ↓: a newer one.
    Newer,
    Close,
    /// The field (focuses the pane).
    Field,
}

/// The find bar (Cmd+F): a glass capsule at the top right of `pane`, in
/// the look of the Go To field: magnifying glass, the query with its
/// caret, "3 of 12", ↑ ↓ and ×. Returns its rect.
pub fn find_bar<H: Clone>(
    p: &mut Painter<H>,
    pane: Rect,
    f: &FindView,
    hit: &dyn Fn(FindHit) -> H,
) -> Rect {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let h = ch * 2;
    let margin = px * 10;
    let w = (px * 400)
        .max(cw * 36)
        .min(pane.w.saturating_sub(margin * 2));
    let r = Rect {
        x: (pane.x + pane.w).saturating_sub(w + margin),
        y: pane.y + margin,
        w,
        h,
    };
    let bg = mix(c.chrome, c.fg, 0.03);
    p.panel_radius(r, bg, h / 2);
    p.hit(r, hit(FindHit::Field));
    let gs = ch * 9 / 10;
    let gx = r.x + px * 14;
    p.symbol(
        "magnifyingglass",
        gx,
        r.y + (h - gs) / 2,
        gs,
        c.dim,
        crate::symbols::Weight::Medium,
    );
    // Buttons at the right: ↑ ↓ ×.
    let b = ch + ch / 3;
    let by = r.y + (h - b) / 2;
    let mut right = r.x + r.w - px * 8;
    for (sym, mark, act) in [
        ("xmark", "×", FindHit::Close),
        ("chevron.down", "v", FindHit::Newer),
        ("chevron.up", "^", FindHit::Older),
    ] {
        right -= b;
        p.icon_button(right, by, b, sym, mark, c.dim, hit(act));
        right -= px * 2;
    }
    // "3 of 12", or "No results" once something is typed.
    let count = if f.query.is_empty() {
        String::new()
    } else if f.total == 0 {
        "No results".to_string()
    } else {
        format!("{} of {}", f.pos, f.total)
    };
    let tone = if f.total == 0 { c.alert } else { c.dim };
    let count_w = p.label_w(&count, Style::Caption);
    let count_x = right.saturating_sub(count_w + px * 8);
    if !count.is_empty() {
        p.label(count_x, r.y, h, &count, tone, Style::Caption, count_w + px);
    }
    // The field.
    let tx = gx + gs + px * 10;
    let room = count_x.saturating_sub(tx + px * 8);
    let before = &f.query[..f.cursor.min(f.query.len())];
    let chars: Vec<char> = f.query.chars().collect();
    // Long text shows the part around the caret.
    let mut skip = 0;
    while skip < chars.len()
        && p.label_w(&before.chars().skip(skip).collect::<String>(), Style::Body) > room
    {
        skip += 1;
    }
    let shown: String = chars.iter().skip(skip).collect();
    if shown.is_empty() {
        p.label(tx, r.y, h, "Find", mix(bg, c.dim, 0.75), Style::Body, room);
    } else {
        p.label(tx, r.y, h, &shown, c.fg, Style::Body, room);
    }
    if f.focused {
        let typed: String = before.chars().skip(skip).collect();
        let x = tx + p.label_w(&typed, Style::Body);
        let caret = ch * 11 / 10;
        p.fill(
            Rect {
                // Just past the last letter, never on it.
                x: x + px,
                y: r.y + (h - caret) / 2,
                w: px * 2,
                h: caret,
            },
            c.tint,
        );
    }
    r
}

/// What a click on a browser pane does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WebHit {
    /// The page's own area: marks where the web view shows.
    Page,
    Back,
    Forward,
    Reload,
    Stop,
    Address,
    Annotate,
    Notes,
    Send,
    Outside,
    /// The note field, and its buttons.
    NoteField,
    NoteSave,
    NoteCancel,
    /// A notice's "Open in Browser" and its ×.
    NoticeOpen,
    NoticeClose,
    /// Rows of the list of notes.
    Edit(u32),
    Delete(u32),
    Clear,
}

/// A browser pane's toolbar.
pub struct WebBar<'a> {
    pub url: &'a str,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    pub notes: usize,
    pub annotating: bool,
    pub list: bool,
    /// The address being typed; `all` = still selected as a whole.
    pub address: Option<(&'a crate::palette::Palette, bool)>,
}

/// The line under the toolbar.
pub enum WebRow<'a> {
    /// The words of a note on the part called `label`.
    Note {
        label: &'a str,
        field: &'a crate::palette::Palette,
    },
    /// Why something didn't happen; `open`: offer the system's browser.
    Notice { text: &'a str, open: bool },
}

/// A button of words; `on` fills it with the accent. Returns its width.
fn web_button<H: Clone>(
    p: &mut Painter<H>,
    right: usize,
    line: Rect,
    label: &str,
    on: bool,
    hit: H,
) -> usize {
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let w = p.label_w(label, Style::Body) + cw * 2;
    let h = (ch * 3 / 2).min(line.h);
    let r = Rect {
        x: right.saturating_sub(w),
        y: line.y + line.h.saturating_sub(h) / 2,
        w,
        h,
    };
    let c = p.c;
    if on {
        p.round(r, h / 2, c.tint);
    } else if p.hovered(r) {
        p.round(r, h / 2, c.hover);
    } else {
        p.round(r, h / 2, mix(c.chrome, c.fg, 0.08));
    }
    let color = if on { c.on_tint } else { c.fg };
    p.label(r.x + cw, r.y, h, label, color, Style::Body, w - cw + px);
    p.hit(r, hit);
    w + px * 4
}

/// A one-line field: its box, the text scrolled to the caret, the caret.
/// `all`: the whole text is selected.
fn web_field<H: Clone>(
    p: &mut Painter<H>,
    bx: Rect,
    field: &crate::palette::Palette,
    all: bool,
    hint: &str,
) {
    let c = p.c;
    let (cw, px) = (p.cw(), p.px());
    p.ring(bx, bx.h / 2, px * 2, c.tint, mix(c.bg, c.fg, 0.03));
    let tx = bx.x + cw;
    let room = bx.w.saturating_sub(cw * 2);
    let text = &field.query;
    let cursor = field.cursor.min(text.len());
    if text.is_empty() {
        p.label(tx, bx.y, bx.h, hint, c.dim, Style::Body, room);
    }
    let mut from = 0;
    for (i, ch) in text[..cursor].char_indices() {
        if p.label_w(&text[from..cursor], Style::Body) <= room {
            break;
        }
        from = i + ch.len_utf8();
    }
    let shown = &text[from..];
    let caret_h = p.ch();
    let top = bx.y + bx.h.saturating_sub(caret_h) / 2;
    if all && !text.is_empty() {
        let w = p.label_w(shown, Style::Body).min(room);
        let mark = Rect {
            x: tx,
            y: top,
            w,
            h: caret_h,
        };
        p.fill_alpha(mark, c.tint, 80);
    }
    p.label(tx, bx.y, bx.h, shown, c.fg, Style::Body, room);
    let x = tx + p.label_w(&text[from..cursor], Style::Body);
    let caret = Rect {
        x: x + px,
        y: top,
        w: px * 2,
        h: caret_h,
    };
    p.fill(caret, c.tint);
}

/// The toolbar of a browser pane in `bar`, and the line under it in `row`.
pub fn browser_bar<H: Clone>(
    p: &mut Painter<H>,
    bar: Rect,
    b: &WebBar,
    row: Rect,
    under: Option<&WebRow>,
    hit: &dyn Fn(WebHit) -> H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.fill(bar, c.chrome);
    let size = (ch * 3 / 2).min(bar.h);
    let y = bar.y + bar.h.saturating_sub(size) / 2;
    let mut x = bar.x + px * 4;
    let reload = match b.loading {
        true => ("xmark", "×", WebHit::Stop),
        false => ("arrow.clockwise", "R", WebHit::Reload),
    };
    for (symbol, mark, act, enabled) in [
        ("chevron.left", "<", WebHit::Back, b.back),
        ("chevron.right", ">", WebHit::Forward, b.forward),
        (reload.0, reload.1, reload.2, true),
    ] {
        let color = if enabled {
            c.fg
        } else {
            mix(c.chrome, c.dim, 0.5)
        };
        p.icon_button(x, y, size, symbol, mark, color, hit(act));
        x += size + px * 2;
    }
    // From the right. Without room for the words, the buttons are icons;
    // one that still doesn't fit is left out: the address stays.
    let mut right = bar.x + bar.w.saturating_sub(px * 4);
    let count = match b.notes {
        1 => "1 note".to_string(),
        n => format!("{n} notes"),
    };
    let number = b.notes.to_string();
    // Its words, the icon and its mark, whether it is on.
    let mut buttons = vec![
        ("", "safari", "\u{2197}", false, WebHit::Outside),
        (
            "Annotate",
            "pencil.tip.crop.circle",
            "+",
            b.annotating,
            WebHit::Annotate,
        ),
    ];
    // Nothing to list or to send before there is a note.
    if b.notes > 0 || b.list {
        buttons.insert(1, (&count, "", &number, b.list, WebHit::Notes));
        buttons.insert(1, ("Send to Agent", "paperplane", ">", false, WebHit::Send));
    }
    let wide = |p: &mut Painter<H>, words: &str| match words {
        "" => size + px * 4,
        _ => p.label_w(words, Style::Body) + cw * 2 + px * 4,
    };
    let all: usize = buttons.iter().map(|b| wide(p, b.0)).sum();
    let words = x + cw * 30 + all <= right;
    for (label, symbol, mark, on, act) in buttons {
        let label = match (words, symbol) {
            (true, _) => label,
            (false, "") => mark,
            (false, _) => "",
        };
        if x + cw * 12 + wide(p, label) > right {
            continue;
        }
        if !label.is_empty() {
            right -= web_button(p, right, bar, label, on, hit(act));
            continue;
        }
        let r = Rect {
            x: right.saturating_sub(size),
            y,
            w: size,
            h: size,
        };
        let color = if on { c.tint } else { c.fg };
        p.icon_button(r.x, r.y, size, symbol, mark, color, hit(act));
        right -= size + px * 4;
    }
    let bx = Rect {
        x: x + px * 4,
        y,
        w: right.saturating_sub(x + px * 8),
        h: size,
    };
    match b.address {
        Some((field, all)) => web_field(p, bx, field, all, "Address or search"),
        None => {
            p.round(bx, size / 2, mix(c.chrome, c.fg, 0.06));
            let room = bx.w.saturating_sub(cw * 2);
            let (text, color) = match b.url {
                "about:blank" => ("Address or search", c.dim),
                url => (crate::browser::view::shown(url), c.fg),
            };
            p.label(bx.x + cw, bx.y, bx.h, text, color, Style::Body, room);
        }
    }
    p.hit(bx, hit(WebHit::Address));
    let line = Rect {
        y: (bar.y + bar.h).saturating_sub(px),
        h: px,
        ..bar
    };
    p.fill(line, c.line);

    let Some(under) = under.filter(|_| row.h > 0) else {
        return;
    };
    p.fill(row, c.chrome);
    let right = row.x + row.w - px * 4;
    let size = (ch * 3 / 2).min(row.h);
    let y = row.y + row.h.saturating_sub(size) / 2;
    match under {
        WebRow::Note { label, field } => {
            let mut end = right;
            end -= web_button(p, end, row, "Cancel", false, hit(WebHit::NoteCancel));
            end -= web_button(p, end, row, "Save Note", true, hit(WebHit::NoteSave));
            let x = row.x + cw;
            let most = end.saturating_sub(x) / 3;
            let w = p.label_w(label, Style::Caption).min(most);
            p.label(x, row.y, row.h, label, c.dim, Style::Caption, w + px);
            let bx = Rect {
                x: x + w + cw,
                y,
                w: end.saturating_sub(x + w + cw * 2),
                h: size,
            };
            web_field(p, bx, field, false, "What should the agent do with it?");
            p.hit(bx, hit(WebHit::NoteField));
        }
        WebRow::Notice { text, open } => {
            let x = right.saturating_sub(size);
            p.icon_button(x, y, size, "xmark", "×", c.dim, hit(WebHit::NoticeClose));
            let mut end = x.saturating_sub(px * 4);
            if *open {
                end -= web_button(
                    p,
                    end,
                    row,
                    "Open in Browser",
                    true,
                    hit(WebHit::NoticeOpen),
                );
            }
            let room = end.saturating_sub(row.x + cw * 2);
            p.label(row.x + cw, row.y, row.h, text, c.alert, Style::Body, room);
        }
    }
    let line = Rect {
        y: (row.y + row.h).saturating_sub(px),
        h: px,
        ..row
    };
    p.fill(line, c.line);
}

/// The notes of a browser pane, in place of the page: (number, the part,
/// the words).
pub fn browser_notes<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    notes: &[(u32, String, &str)],
    hit: &dyn Fn(WebHit) -> H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.fill(area, c.bg);
    let row_h = ch * 3;
    let right = area.x + area.w.saturating_sub(px * 6);
    if notes.is_empty() {
        let text = "No notes yet. Press Annotate and click a part of the page.";
        let room = area.w.saturating_sub(cw * 4);
        p.label(
            area.x + cw * 2,
            area.y,
            row_h,
            text,
            c.dim,
            Style::Body,
            room,
        );
        return;
    }
    let mut y = area.y + px * 4;
    // The newest are the ones being worked on: they stay in view.
    let fit = (area.h.saturating_sub(row_h) / row_h.max(1)).max(1);
    for (id, label, words) in notes.iter().skip(notes.len().saturating_sub(fit)) {
        let line = Rect {
            x: area.x,
            y,
            w: area.w,
            h: row_h,
        };
        let mut end = right;
        end -= web_button(p, end, line, "Delete", false, hit(WebHit::Delete(*id)));
        end -= web_button(p, end, line, "Edit", false, hit(WebHit::Edit(*id)));
        let x = area.x + cw * 2;
        let room = end.saturating_sub(x + cw);
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        p.label(x, y + ch / 4, ch * 3 / 2, &words, c.fg, Style::Body, room);
        p.label(x, y + ch * 3 / 2, ch, label, c.dim, Style::Caption, room);
        let under = Rect {
            y: (y + row_h).saturating_sub(px),
            h: px,
            ..line
        };
        p.fill(under, c.line);
        y += row_h;
    }
    let line = Rect {
        x: area.x,
        y,
        w: area.w,
        h: row_h.min((area.y + area.h).saturating_sub(y)),
    };
    web_button(p, right, line, "Delete All", false, hit(WebHit::Clear));
}

/// What a click in the Quick Command window does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CmdHit {
    Focus(crate::quickcmd::Field),
    Step(crate::quickcmd::Field, i32),
    /// The folder's "Choose…" button.
    Choose,
    /// The × in the hotkey box.
    ClearKey,
}

/// The Quick Command window (a name, the command, its hotkey, folder and
/// where it runs), centered in `area`; `problem` says why Save can't work.
/// Buttons come back as `CmdHit::Focus` of their field.
#[allow(clippy::too_many_arguments)]
pub fn command_form<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    f: &crate::quickcmd::CommandForm,
    problem: Option<&str>,
    hit: &dyn Fn(CmdHit) -> H,
    outside: H,
    inside: H,
) {
    use crate::quickcmd::{Field, Open};
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let row_h = ch * 2;
    let rows = [
        Field::Name,
        Field::Command,
        Field::Key,
        Field::Folder,
        Field::Open,
    ];
    let cells = 70.min(area.w / cw.max(1)).max(34);
    let w = cells * cw;
    let label_w = 14 * cw;
    let cwide = w.saturating_sub(label_w + 4 * cw);
    // The command wraps, so all of it shows (up to 4 lines, then the
    // lines around the caret).
    let cmd_lines = wrap_text(p, &f.command.query, cwide.saturating_sub(cw * 2))
        .len()
        .clamp(1, 4);
    let extra = (cmd_lines - 1) * ch;
    let h = ch * 3 + rows.len() * row_h + extra + ch * 3 + ch * 3 + ch;
    let r = Rect {
        x: area.x + area.w.saturating_sub(w) / 2,
        y: area.y + area.h.saturating_sub(h) / 3,
        w,
        h,
    };
    p.hit(area, outside);
    p.fill_alpha(area, 0x000000, 90);
    let bg = mix(c.chrome, c.fg, 0.04);
    p.panel(r, bg);
    p.hit(r, inside);
    let title = if f.editing.is_some() {
        "Edit Command"
    } else {
        "New Command"
    };
    p.label(
        r.x + 2 * cw,
        r.y + ch / 2,
        ch * 2,
        title,
        c.fg,
        Style::Title,
        r.w,
    );
    let cx = r.x + 2 * cw + label_w;
    let mut y = r.y + ch * 3;
    for row in rows {
        let focused = f.focus == row;
        let ty = y + (row_h - ch) / 2;
        let this_h = if row == Field::Command {
            row_h + extra
        } else {
            row_h
        };
        let line = Rect {
            x: r.x + px * 3,
            y,
            w: r.w.saturating_sub(px * 6),
            h: this_h,
        };
        if focused {
            let rad = p.radius();
            p.round(line, rad, mix(bg, c.fg, 0.05));
        }
        p.hit(line, hit(CmdHit::Focus(row)));
        let label = match row {
            Field::Name => "Name",
            Field::Command => "Command",
            Field::Key => "Hotkey",
            Field::Folder => "Folder",
            Field::Open => "Runs in",
            _ => "",
        };
        let tone = if focused { c.fg } else { c.dim };
        p.text(r.x + 2 * cw, ty, label, tone, false, 13);
        match row {
            Field::Name => {
                form_text_field(p, bg, cx, y, cwide, &f.name, focused, "e.g. Run tests", 1);
            }
            Field::Command => {
                form_text_field(
                    p,
                    bg,
                    cx,
                    y,
                    cwide,
                    &f.command,
                    focused,
                    "e.g. cargo test",
                    cmd_lines,
                );
            }
            Field::Key => {
                // A box that shows the hotkey, or asks for one while focused.
                let bx = Rect {
                    x: cx,
                    y: y + ch / 4,
                    w: cwide,
                    h: ch + ch / 2,
                };
                let edge = if focused { c.tint } else { mix(bg, c.fg, 0.2) };
                let t = if focused { px * 2 } else { px };
                let rad = p.radius();
                p.ring(bx, rad, t, edge, mix(c.bg, c.fg, 0.03));
                let bty = bx.y + (bx.h - ch) / 2;
                let room = cwide / cw.max(1);
                let (text, color) = match (f.key.is_empty(), focused) {
                    (true, true) => ("Press the keys (with ⌘, ⌃ or ⌥)".to_string(), c.dim),
                    (true, false) => ("None".to_string(), c.dim),
                    (false, _) => (crate::quickcmd::key_label(&f.key), c.fg),
                };
                p.text(
                    bx.x + cw,
                    bty,
                    &text,
                    color,
                    !f.key.is_empty(),
                    room.saturating_sub(5),
                );
                if !f.key.is_empty() {
                    let x = (bx.x + bx.w).saturating_sub(cw * 3);
                    let xb = Rect {
                        x,
                        y: bx.y,
                        w: cw * 3,
                        h: bx.h,
                    };
                    let tint = if p.hovered(xb) { c.fg } else { c.dim };
                    p.text(x + cw, bty, "×", tint, false, 1);
                    p.hit(xb, hit(CmdHit::ClearKey));
                }
            }
            Field::Folder => {
                let bw = 10 * cw;
                form_text_field(
                    p,
                    bg,
                    cx,
                    y,
                    cwide.saturating_sub(bw + cw),
                    &f.folder,
                    focused,
                    "the current space's folder",
                    1,
                );
                let b = Rect {
                    x: cx + cwide - bw + px * 8,
                    y: y + ch / 4,
                    w: bw - px * 8,
                    h: ch + ch / 2,
                };
                let fill = if p.hovered(b) {
                    mix(bg, c.fg, 0.17)
                } else {
                    mix(bg, c.fg, 0.1)
                };
                p.round(b, b.h / 2, fill);
                let tw = p.label_w("Choose…", Style::Body);
                p.label(
                    b.x + b.w.saturating_sub(tw) / 2,
                    b.y,
                    b.h,
                    "Choose…",
                    c.fg,
                    Style::Body,
                    b.w,
                );
                p.hit(b, hit(CmdHit::Choose));
            }
            Field::Open => {
                let color = if focused { c.fg } else { c.dim };
                p.text(cx, ty, "‹", color, true, 1);
                p.hit(
                    Rect {
                        x: cx,
                        y,
                        w: 2 * cw,
                        h: row_h,
                    },
                    hit(CmdHit::Step(Field::Open, -1)),
                );
                let value = f.open.label();
                let x = cx + 2 * cw;
                p.text(x, ty, value, c.fg, focused, value.chars().count());
                let x = x + p.text_w(value, focused) + cw;
                p.text(x, ty, "›", color, true, 1);
                p.hit(
                    Rect {
                        x,
                        y,
                        w: 2 * cw,
                        h: row_h,
                    },
                    hit(CmdHit::Step(Field::Open, 1)),
                );
                let note = match f.open {
                    Open::Tab => "a new tab in this space",
                    Open::Split => "a split beside the current pane",
                    Open::Current => "typed into the focused terminal",
                    Open::Background => "listed under Background in the sidebar",
                };
                let nx = x + 3 * cw;
                let room = (cx + cwide).saturating_sub(nx) / cw.max(1);
                p.text(nx, ty, note, c.dim, false, room);
            }
            _ => {}
        }
        y += this_h;
    }
    // A hotkey that something else uses, then what's missing.
    let mut notes = Vec::new();
    if let Some(taken) = &f.key_taken {
        notes.push((format!("This hotkey now runs it instead of {taken}"), c.dim));
    }
    if let Some(problem) = problem {
        notes.push((problem.to_string(), c.alert));
    }
    for (i, (note, color)) in notes.iter().take(2).enumerate() {
        p.text(
            cx,
            y + ch / 4 + i * ch,
            note,
            *color,
            false,
            cwide / cw.max(1),
        );
    }
    y += ch * 3;
    let bh = ch + ch / 2;
    let width = |p: &Painter<H>, label: &str| p.label_w(label, Style::Body) + px * 36;
    let button = |p: &mut Painter<H>, x: usize, label: &str, field: Field, primary: bool| {
        let b = Rect {
            x,
            y,
            w: width(p, label),
            h: bh,
        };
        let fill = if primary { c.tint } else { mix(bg, c.fg, 0.1) };
        let fill = if p.hovered(b) {
            mix(fill, c.fg, 0.12)
        } else {
            fill
        };
        if f.focus == field {
            p.ring(b, b.h / 2, px * 2, c.fg, fill);
        } else {
            p.round(b, b.h / 2, fill);
        }
        let tc = if primary { c.on_tint } else { c.fg };
        let style = if primary {
            Style::Emphasis
        } else {
            Style::Body
        };
        let tw = p.label_w(label, style);
        p.label(b.x + (b.w - tw) / 2, y, bh, label, tc, style, b.w);
        p.hit(b, hit(CmdHit::Focus(field)));
    };
    if f.shows(Field::Delete) {
        button(p, r.x + 2 * cw, "Delete", Field::Delete, false);
    }
    let save_w = width(p, "Save");
    let cancel_w = width(p, "Cancel");
    let right = r.x + r.w - 2 * cw;
    button(p, right - save_w, "Save", Field::Save, true);
    button(
        p,
        right - save_w - px * 10 - cancel_w,
        "Cancel",
        Field::Cancel,
        false,
    );
    p.label(
        r.x + 2 * cw,
        y + bh + ch / 4,
        ch + ch / 2,
        "Tab next\u{2003} ←→ change\u{2003} ⌫ clear hotkey\u{2003} ↵ save\u{2003} esc cancel",
        mix(bg, c.dim, 0.8),
        Style::Caption,
        r.w,
    );
}

/// Where each of `n` tabs starts in the tab row `area` (`right`: its
/// status items), as `tab_bar` lays them out.
pub fn tab_xs(area: Rect, n: usize, right: &[String], cw: usize) -> Vec<usize> {
    let right_cells = right.join("  ·  ").chars().count();
    let tab_w = tab_cells(n, (area.w / cw.max(1)).saturating_sub(right_cells + 2));
    (0..n).map(|i| area.x + i * tab_w * cw).collect()
}

/// Width of each tab in cells, so `n` tabs plus the "+" fit in `cells`.
pub fn tab_cells(n: usize, cells: usize) -> usize {
    if n == 0 {
        return 0;
    }
    (cells.saturating_sub(4) / n).clamp(6, 28)
}

/// The tab row: a chip per tab (agent mark, tinted when an agent needs
/// you), a close "×" on the current or hovered one, "+", and `right`
/// (status items) at the right end, which `status` makes a button.
/// `tab_hit(i, close)`.
#[allow(clippy::too_many_arguments)]
pub fn tab_bar<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    tabs: &[TabChip],
    right: &[String],
    tab_hit: &dyn Fn(usize, bool) -> H,
    new: H,
    none: H,
    buttons: &[(&str, bool, H)],
    status: Option<H>,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, none);
    // On glass: one capsule along the row (Safari's tab bar).
    let strip = Painter::<H>::inset(area, px * 3);
    if !p.glass_panel(strip, strip.h / 2) {
        p.fill(area, c.chrome);
        p.fill(
            Rect {
                y: (area.y + area.h).saturating_sub(px),
                h: px,
                ..area
            },
            c.line,
        );
    }
    let ty = area.y + area.h.saturating_sub(ch) / 2;
    let right_text = right.join("  ·  ");
    let right_cells = right_text.chars().count();
    let cells = area.w / cw;
    let tab_w = tab_cells(tabs.len(), cells.saturating_sub(right_cells + 2));
    let mut x = area.x;
    let (fade0, shift0) = (p.frame.fade(), p.frame.shift());
    for (i, tab) in tabs.iter().enumerate() {
        p.frame.set_motion(
            if tab.lifted { fade0 / 3 } else { fade0 },
            (shift0.0 + tab.shift, shift0.1),
        );
        let r = Rect {
            x,
            y: area.y,
            w: tab_w * cw,
            h: area.h.saturating_sub(px),
        };
        let hovered = p.hovered(r);
        let agent_tint = match tab.agent {
            Some((_, Tone::Alert)) => Some(c.alert),
            _ => None,
        };
        // A capsule per tab (Safari-like): the current one raised, the
        // others only under the mouse.
        let bg = match (tab.current, agent_tint) {
            (true, Some(a)) => mix(c.selected, a, 0.22),
            (true, None) => c.selected,
            (false, Some(a)) => mix(c.chrome, a, 0.22),
            (false, None) if hovered => c.hover,
            (false, None) => c.chrome,
        };
        let inset = (area.h / 7).max(px);
        let chip = Rect {
            x: r.x + inset,
            y: r.y + inset,
            w: r.w.saturating_sub(2 * inset),
            h: r.h.saturating_sub(2 * inset),
        };
        if bg != c.chrome {
            let rad = p.radius() + inset;
            p.round(chip, rad, bg);
        }
        let mut col = 1;
        if let Some((mark, tone)) = tab.agent {
            let m = mark_glyph(mark, tone, p.tick);
            p.text(x + cw, ty, &m, c.tone(tone), true, 1);
            col += 2;
        }
        if let Some(icon) = tab.icon {
            let s = p.icon_px();
            let iy = r.y + r.h.saturating_sub(s) / 2;
            let tint = if tab.current { c.fg } else { c.dim };
            p.icon(x + col * cw, iy, s, icon, tint);
            col += 3;
        } else if let Some(symbol) = tab.symbol {
            let s = p.symbol_px();
            let iy = r.y + r.h.saturating_sub(s) / 2;
            let tint = if tab.current { c.tint } else { c.dim };
            let weight = crate::symbols::Weight::Regular;
            if p.symbol(symbol, x + col * cw, iy, s, tint, weight) {
                col += 3;
            }
        }
        let room = tab_w.saturating_sub(col + 3);
        let color = if tab.current { c.fg } else { c.dim };
        p.name(x + col * cw, ty, tab.title, color, tab.current, room);
        p.hit(r, tab_hit(i, false));
        if tab.current || hovered {
            let size = chip.h.saturating_sub(inset * 2).max(ch);
            let cx = (chip.x + chip.w).saturating_sub(size + inset);
            let cy = chip.y + chip.h.saturating_sub(size) / 2;
            p.icon_button(cx, cy, size, "xmark", "×", c.dim, tab_hit(i, true));
        }
        x += r.w;
    }
    p.frame.set_motion(fade0, shift0);
    {
        let size = area.h.saturating_sub(px) * 3 / 4;
        let y = area.y + area.h.saturating_sub(size) / 2;
        p.icon_button(x + cw / 2, y, size, "plus", "+", c.dim, new);
        x += size + cw / 2;
    }
    // Toolbar buttons at the right end (the + menu, Files, Changes): SF
    // Symbols in a rounded square, filled while the list is open, then the
    // status.
    let mut right_edge = area.x + area.w - px * 6;
    let bh = area.h.saturating_sub(px * 10).max(ch);
    let by = area.y + area.h.saturating_sub(bh) / 2;
    for (label, on, h) in buttons.iter().rev() {
        let sym = match *label {
            "+" => Some("plus"),
            "Files" => Some(FILES_SYMBOL),
            "Changes" => Some(CHANGES_SYMBOL),
            _ => None,
        };
        if *label == "+" {
            if right_edge < x + 4 * cw + bh {
                break;
            }
            right_edge -= bh + px * 2;
            p.icon_button(right_edge, by, bh, "plus", "+", c.dim, h.clone());
            continue;
        }
        if let Some(sym) = sym {
            if right_edge < x + 4 * cw + bh {
                break;
            }
            right_edge -= bh + px * 2;
            let b = Rect {
                x: right_edge,
                y: by,
                w: bh,
                h: bh,
            };
            let over = p.hovered(b);
            let rad = p.radius();
            if *on {
                p.round(b, rad, c.selected);
            } else if over {
                p.round(b, rad, c.hover);
            }
            let tint = if *on || over { c.fg } else { c.dim };
            let s = p.symbol_px().min(bh);
            if !p.symbol(
                sym,
                b.x + (bh - s) / 2,
                b.y + (bh - s) / 2,
                s,
                tint,
                crate::symbols::Weight::Medium,
            ) {
                p.label(b.x, b.y, bh, &label[..1], tint, Style::Body, bh);
            }
            p.hit(b, h.clone());
            continue;
        }
        let s = p.symbol_px() * 9 / 10;
        let lead = if sym.is_some() { s + px * 6 } else { 0 };
        let bw = lead + p.label_w(label, Style::Body) + px * 20;
        if right_edge < x + 4 * cw + bw {
            break;
        }
        right_edge -= bw + px * 2;
        let b = Rect {
            x: right_edge,
            y: by,
            w: bw,
            h: bh,
        };
        let over = p.hovered(b);
        if *on {
            p.round(b, bh / 2, c.selected);
        } else if over {
            p.round(b, bh / 2, c.hover);
        }
        let tint = if *on || over { c.fg } else { c.dim };
        if let Some(sym) = sym {
            p.symbol(
                sym,
                b.x + px * 10,
                b.y + (bh - s) / 2,
                s,
                tint,
                crate::symbols::Weight::Regular,
            );
        }
        p.label(b.x + px * 10 + lead, b.y, bh, label, tint, Style::Body, bw);
        p.hit(b, h.clone());
    }
    if right_cells > 0 && x + 4 * cw + (right_cells + 1) * cw < right_edge {
        let w = p.text_w(&right_text, false);
        let r = Rect {
            x: right_edge.saturating_sub(w + 2 * cw),
            y: by,
            w: w + 2 * cw,
            h: bh,
        };
        let over = status.is_some() && p.hovered(r);
        if over {
            let rad = p.radius();
            p.round(r, rad, c.hover);
        }
        let color = if over { c.fg } else { c.dim };
        p.text_right(right_edge - cw, ty, &right_text, color, right_cells);
        if let Some(h) = status {
            p.hit(r, h);
        }
    }
}

/// SF Symbols of the Files and Changes lists (toolbar buttons, titles).
pub const FILES_SYMBOL: &str = "sidebar.right";
pub const CHANGES_SYMBOL: &str = "arrow.triangle.branch";
pub const PULL_SYMBOL: &str = "arrow.triangle.pull";
/// Only some folders are checked out.
pub const ONLY_SYMBOL: &str = "line.3.horizontal.decrease";
pub const CONFLICT_SYMBOL: &str = "exclamationmark.triangle";

/// Something above the changes (the branch's pull request, a merge that
/// stopped): what it is about, how it stands (`word`, in `color`). A click
/// opens it, if there is something to open.
pub fn panel_row<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    symbol: &'static str,
    text: &str,
    word: &str,
    color: u32,
    hit: Option<H>,
) -> Rect {
    let (cw, ch) = (p.cw(), p.ch());
    let height = ch * 3 / 2;
    if area.h < height * 2 {
        return area;
    }
    let r = Rect { h: height, ..area };
    p.fill(r, p.c.chrome);
    if hit.is_some() && p.hovered(r) {
        let (c, rad) = (p.c.hover, p.radius());
        p.round(r, rad, c);
    }
    let y = area.y + (height - ch) / 2;
    let size = p.symbol_px().min(ch);
    let mut x = area.x + cw;
    if p.symbol(
        symbol,
        x,
        area.y + (height - size) / 2,
        size,
        color,
        crate::symbols::Weight::Medium,
    ) {
        x += size + cw / 2;
    }
    let right = area.x + area.w.saturating_sub(cw);
    let left = match word.is_empty() {
        true => right,
        false => p.text_right(right, y, word, color, area.w / cw / 2),
    };
    p.text(x, y, text, p.c.fg, false, left.saturating_sub(x + cw) / cw);
    if let Some(hit) = hit {
        p.hit(r, hit);
    }
    Rect {
        y: area.y + height,
        h: area.h - height,
        ..area
    }
}

/// A row of a side list (Changes, Files).
pub struct ListRow<'a> {
    pub mark: &'a str,
    pub mark_color: u32,
    /// An SF Symbol after the mark (folder, document), tinted `icon_color`.
    pub icon: Option<&'static str>,
    pub icon_color: u32,
    pub text: &'a str,
    pub depth: usize,
    pub bold: bool,
    /// At the right end, in a color.
    pub word: Option<(&'a str, u32)>,
}

/// The right-hand panel: a title, an optional note (an error, "no
/// changes"), and rows from `scroll` on. `row_hit(i)` for row i.
#[allow(clippy::too_many_arguments)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilesAction {
    FindProject,
    SearchText,
    CopyTo,
    MoveTo,
    Duplicate,
    ChildFile,
    ChildFolder,
    Back,
    Forward,
    Up,
    Home,
    Path,
    Filter,
    Hidden,
    Refresh,
    NewFile,
    NewFolder,
    Rename,
    CopyPath,
}

pub fn files_toolbar<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    path: &str,
    hit: &dyn Fn(FilesAction) -> H,
) -> Rect {
    p.fill(area, p.c.chrome);
    let ch = p.ch();
    let color = p.c.dim;
    let buttons = [
        ("chevron.left", "‹", FilesAction::Back),
        ("chevron.right", "›", FilesAction::Forward),
        ("arrow.up", "↑", FilesAction::Up),
        ("house", "⌂", FilesAction::Home),
        ("magnifyingglass", "?", FilesAction::Filter),
        ("text.magnifyingglass", "T", FilesAction::SearchText),
        (
            "folder.badge.magnifyingglass",
            "F",
            FilesAction::FindProject,
        ),
        ("eye", "·", FilesAction::Hidden),
        ("arrow.clockwise", "↻", FilesAction::Refresh),
        ("doc.badge.plus", "+", FilesAction::NewFile),
        ("folder.badge.plus", "+D", FilesAction::NewFolder),
        ("pencil", "R", FilesAction::Rename),
        ("doc.on.doc", "C", FilesAction::CopyPath),
    ];
    let size = (area.w / buttons.len()).min(ch * 2).max(1);
    for (i, (symbol, fallback, action)) in buttons.into_iter().enumerate() {
        p.icon_button(
            area.x + i * size,
            area.y,
            size,
            symbol,
            fallback,
            color,
            hit(action),
        );
    }
    let r = Rect {
        x: area.x,
        y: area.y + size,
        w: area.w,
        h: ch * 2,
    };
    p.label(
        r.x + p.cw(),
        r.y,
        r.h,
        path,
        color,
        Style::Caption,
        r.w.saturating_sub(p.cw() * 2),
    );
    p.hit(r, hit(FilesAction::Path));
    Rect {
        y: r.y + r.h,
        h: area.h.saturating_sub(size + r.h),
        ..area
    }
}

/// The Changes list's buttons (commit, draft with an agent, pull, push):
/// labels when they fit, icons otherwise. Returns the list's area under
/// them (the whole area when it's too short for both).
pub fn changes_toolbar<H: Clone>(p: &mut Painter<H>, area: Rect, actions: [H; 5]) -> Rect {
    let height = p.ch() * 3 / 2;
    if area.h < height * 2 {
        return area;
    }
    p.fill(Rect { h: height, ..area }, p.c.chrome);
    let buttons = [
        ("Review", "text.magnifyingglass", "R"),
        ("Commit…", "checkmark.circle", "✓"),
        ("Draft", "pencil", "D"),
        ("Pull", "arrow.down", "↓"),
        ("Push", "arrow.up", "↑"),
    ];
    let width = buttons
        .iter()
        .map(|(label, ..)| label.chars().count() + 2)
        .sum::<usize>()
        * p.cw();
    let slot = area.w / buttons.len();
    let size = height.min(slot);
    let mut x = area.x;
    for ((label, symbol, fallback), hit) in buttons.into_iter().zip(actions) {
        if width <= area.w {
            x += p.button(x, area.y, height, label, p.c.dim, hit).w;
        } else {
            p.icon_button(
                x + (slot - size) / 2,
                area.y + (height - size) / 2,
                size,
                symbol,
                fallback,
                p.c.dim,
                hit,
            );
            x += slot;
        }
    }
    Rect {
        y: area.y + height,
        h: area.h - height,
        ..area
    }
}

#[allow(clippy::too_many_arguments)]
pub fn side_list<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    title: &str,
    note: &str,
    symbol: &'static str,
    rows: &[ListRow],
    scroll: usize,
    row_hit: &dyn Fn(usize) -> H,
    options: Option<H>,
    close: H,
    none: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, none);
    // On glass: a floating rounded panel like the sidebar's, the list
    // inside it.
    let float = Painter::<H>::inset(area, px * 6);
    let glass = p.glass_panel(float, p.radius() * 3);
    if !glass {
        p.fill(area, c.chrome);
        p.fill(Rect { w: px, ..area }, c.line);
    }
    let area = if glass {
        Painter::<H>::inset(float, px * 2)
    } else {
        area
    };
    let head = ch + ch / 2;
    let s = p.symbol_px().min(ch);
    let lead = if p.symbol(
        symbol,
        area.x + cw,
        area.y + ch / 4 + ch.saturating_sub(s) / 2,
        s,
        c.dim,
        crate::symbols::Weight::Medium,
    ) {
        s + cw / 2
    } else {
        0
    };
    p.text(
        area.x + cw + lead,
        area.y + ch / 4,
        title,
        c.dim,
        true,
        (area.w.saturating_sub(lead) / cw).saturating_sub(if options.is_some() { 9 } else { 5 }),
    );
    if let Some(options) = options.filter(|_| area.w >= 9 * cw) {
        p.icon_button(
            area.x + area.w - 7 * cw,
            area.y,
            head,
            "ellipsis.circle",
            "…",
            c.dim,
            options,
        );
    }
    p.button(
        area.x + area.w.saturating_sub(3 * cw),
        area.y,
        head,
        "×",
        c.dim,
        close,
    );
    let mut y = area.y + head;
    let cells = (area.w / cw).saturating_sub(2);
    if !note.is_empty() {
        p.text(area.x + cw, y + ch / 4, note, c.dim, false, cells);
        y += ch + ch / 2;
    }
    let row_h = ch + ch / 4;
    for (i, row) in rows.iter().enumerate().skip(scroll) {
        if y + row_h > area.y + area.h {
            break;
        }
        let r = Rect {
            x: area.x + px,
            y,
            w: area.w - px,
            h: row_h,
        };
        if p.hovered(r) {
            if glass {
                let rad = p.radius();
                p.round(r, rad, c.hover);
            } else {
                p.fill(r, c.hover);
            }
        }
        let x = area.x + cw + row.depth * 2 * cw;
        let mark_cells = row.mark.chars().count().max(1);
        p.text(x, y + ch / 8, row.mark, row.mark_color, true, mark_cells);
        let mut tx = x + (mark_cells + 1) * cw;
        if let Some(icon) = row.icon {
            let s = p.symbol_px().min(ch);
            if p.symbol(
                icon,
                tx,
                y + row_h.saturating_sub(s) / 2,
                s,
                row.icon_color,
                crate::symbols::Weight::Regular,
            ) {
                tx += s + cw / 2;
            }
        }
        let mut end = area.x + area.w;
        if let Some((word, color)) = row.word {
            end = p.text_right(end - cw, y + ch / 8, word, color, area.w / cw / 2);
        }
        let room = end.saturating_sub(tx + cw) / cw;
        // A repository in a folder: its own name says more than the way.
        let name = row.text.rsplit('/').next().unwrap_or_default();
        let short = match row.word {
            Some(_) if row.text.chars().count() > room && name != row.text => format!("…/{name}"),
            _ => row.text.to_string(),
        };
        p.text(tx, y + ch / 8, &short, c.fg, row.bold, room);
        p.hit(r, row_hit(i));
        y += row_h;
    }
}

/// A pane's header: agent mark and state, title, where it runs, then
/// buttons at the right (split, zoom, close).
#[allow(clippy::too_many_arguments)]
pub fn pane_header<H: Clone>(
    p: &mut Painter<H>,
    r: Rect,
    title: &str,
    detail: &str,
    agent: Option<(&str, Tone, &str)>,
    icon: Option<&crate::icons::Icon>,
    focused: bool,
    buttons: &[(&str, H)],
    focus: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let alert = matches!(agent, Some((_, Tone::Alert, _)));
    // Drawn above the glass (layer 1+): a glass capsule along the header
    // like the tab row's, washed in the accent when focused.
    let strip = Painter::<H>::inset(r, px * 2);
    let on_glass = p.frame.layer() >= 1 && p.glass_panel(strip, strip.h / 2);
    if on_glass {
        if alert {
            p.round_alpha(strip, strip.h / 2, c.alert, 60);
        } else if focused {
            p.round(strip, strip.h / 2, c.selected);
        }
    } else {
        let bg = match agent {
            Some((_, Tone::Alert, _)) => mix(c.chrome, c.alert, 0.18),
            _ if focused => c.selected,
            _ => c.chrome,
        };
        p.fill(r, bg);
        p.fill(
            Rect {
                y: (r.y + r.h).saturating_sub(px),
                h: px,
                ..r
            },
            c.line,
        );
    }
    p.hit(r, focus);
    let ty = r.y + r.h.saturating_sub(ch) / 2;
    // Buttons first (right to left) so we know the room left for text.
    let mut right = r.x + r.w - px * 4;
    let size = r.h.saturating_sub(px * 6).max(ch);
    // A narrow pane keeps room for its title: the buttons that don't fit
    // are left out from the left (close stays; the rest are in the
    // header's right-click menu).
    let keep = r.x + cw * 8;
    for (label, h) in buttons.iter().rev() {
        let sym = match *label {
            "…" => Some("ellipsis"),
            "◧" => Some("rectangle.split.2x1"),
            "⬒" => Some("rectangle.split.1x2"),
            "□" => Some("arrow.up.left.and.arrow.down.right"),
            "▣" => Some("arrow.down.right.and.arrow.up.left"),
            "▲" => Some("macwindow.on.rectangle"),
            "▼" => Some("rectangle.inset.filled"),
            "×" => Some("xmark"),
            _ => None,
        };
        let need = match sym {
            Some(_) => size + px * 2,
            None => p.label_w(label, Style::Body) + 2 * cw,
        };
        if right < keep + need && *label != "×" {
            break;
        }
        match sym {
            Some(sym) => {
                right = right.saturating_sub(size + px * 2);
                let by = r.y + r.h.saturating_sub(size) / 2;
                p.icon_button(right, by, size, sym, label, c.dim, h.clone());
            }
            None => {
                let bw = p.label_w(label, Style::Body) + 2 * cw;
                right = right.saturating_sub(bw);
                p.button(right, r.y, r.h.saturating_sub(px), label, c.dim, h.clone());
            }
        }
    }
    let mut x = r.x + cw;
    if let Some(icon) = icon {
        let s = p.icon_px();
        let tint = if focused { c.fg } else { c.dim };
        p.icon(x, r.y + r.h.saturating_sub(s) / 2, s, icon, tint);
        x += 3 * cw;
    }
    if let Some((mark, tone, words)) = agent {
        let color = c.tone(tone);
        let m = mark_glyph(mark, tone, p.tick);
        p.text(x, ty, &m, color, true, 1);
        x += 2 * cw;
        let n = words.chars().count();
        if !words.is_empty() && x + (n + 2) * cw < right {
            p.text(x, ty, words, color, true, n);
            x += (n + 2) * cw;
        }
    }
    let room = right.saturating_sub(x + cw) / cw;
    let color = if focused { c.fg } else { c.dim };
    let used = p.text(x, ty, title, color, focused, room);
    let left = room.saturating_sub(used + 2);
    if !detail.is_empty() && left > 3 {
        p.text(x + (used + 2) * cw, ty, detail, c.dim, false, left);
    }
}

/// An in-app notice (agent finished or needs you).
pub struct Toast<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub tone: Tone,
    /// The agent's logo, before the title.
    pub icon: Option<&'static crate::icons::Icon>,
    /// Allow and Deny buttons (the agent asks for a permission).
    pub allow: bool,
    /// Or one button that does what a click on the toast does; the text
    /// may take two lines then.
    pub button: Option<&'a str>,
}

/// What part of a toast was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastPart {
    Open,
    Close,
    Allow,
    Deny,
}

/// Toasts stacked at the top right of `area`, newest first, like macOS
/// notifications: a rounded banner, the agent's logo (or a state symbol
/// in a colored circle), a bold title and a line of text; × on hover;
/// an Allow button at the right when asked. `toast_hit(i, part)`.
pub fn toasts<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    items: &[Toast],
    looks: &[crate::motion::Look],
    toast_hit: &dyn Fn(usize, ToastPart) -> H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let w = (px * 340).min(area.w.saturating_sub(2 * cw));
    let h = ch * 3 + ch / 2;
    let mut y = area.y + px * 12;
    for (i, t) in items.iter().enumerate() {
        // Room for a second line of text.
        let h = if t.button.is_some() { h + ch } else { h };
        if y + h > area.y + area.h {
            break;
        }
        let r = Rect {
            x: (area.x + area.w).saturating_sub(w + px * 12),
            y,
            w,
            h,
        };
        let look = looks.get(i).copied().unwrap_or(crate::motion::Look::STILL);
        p.frame.set_motion(look.fade, look.shift);
        let color = c.tone(t.tone);
        let bg = mix(c.chrome, c.fg, 0.05);
        p.panel_radius(r, bg, px * 18);
        p.hit(r, toast_hit(i, ToastPart::Open));
        let icon_s = ch * 2;
        let ix = r.x + px * 14;
        let iy = r.y + (h - icon_s) / 2;
        match t.icon {
            Some(icon) => p.icon(ix, iy, icon_s, icon, c.fg),
            None => {
                let ir = Rect {
                    x: ix,
                    y: iy,
                    w: icon_s,
                    h: icon_s,
                };
                p.round(ir, icon_s / 2, color);
                let sym = match t.tone {
                    Tone::Alert => "exclamationmark",
                    Tone::Done => "checkmark",
                    _ => "ellipsis",
                };
                let s = icon_s * 11 / 20;
                p.symbol(
                    sym,
                    ix + (icon_s - s) / 2,
                    iy + (icon_s - s) / 2,
                    s,
                    0xffffff,
                    crate::symbols::Weight::Semibold,
                );
            }
        }
        let tx = ix + icon_s + px * 12;
        let mut right = (r.x + r.w).saturating_sub(px * 14);
        let mut buttons = Vec::new();
        if t.allow {
            // Capsules like a notification's buttons: Allow in the accent
            // color, Deny plain, left of it.
            buttons.push(("Allow", ToastPart::Allow, true));
            buttons.push(("Deny", ToastPart::Deny, false));
        }
        buttons.extend(t.button.map(|b| (b, ToastPart::Open, true)));
        if !buttons.is_empty() {
            let bh = ch + ch / 2;
            let y = r.y + (h - bh) / 2;
            for (label, part, accent) in buttons {
                let lw = p.label_w(label, Style::Emphasis);
                let bw = lw + px * 24;
                let b = Rect {
                    x: right.saturating_sub(bw),
                    y,
                    w: bw,
                    h: bh,
                };
                let (fill, text) = if accent {
                    (c.tint, c.on_tint)
                } else {
                    (mix(bg, c.fg, 0.12), c.fg)
                };
                let fill = if p.hovered(b) {
                    mix(fill, c.fg, 0.15)
                } else {
                    fill
                };
                p.round(b, bh / 2, fill);
                p.label(
                    b.x + (bw - lw) / 2,
                    b.y,
                    bh,
                    label,
                    text,
                    Style::Emphasis,
                    bw,
                );
                p.hit(b, toast_hit(i, part));
                right = b.x.saturating_sub(px * 8);
            }
            right = right.saturating_sub(px * 2);
        }
        let room = right.saturating_sub(tx);
        let line = ch + ch / 4;
        let mut body = vec![t.body];
        if t.button.is_some() && p.label_w(t.body, Style::Body) > room {
            let lines = wrap_text(p, t.body, room);
            // The second one has the rest, cut when it is too long.
            if let Some(&(at, _)) = lines.get(1) {
                body = vec![t.body[..at].trim_end(), &t.body[at..]];
            }
        }
        let top = r.y + (h - (1 + body.len()) * line) / 2;
        // A state dot before the title (an agent's logo shows no state).
        let mut title_x = tx;
        if t.icon.is_some() {
            let d = ch / 2;
            p.round(
                Rect {
                    x: tx,
                    y: top + (line - d) / 2,
                    w: d,
                    h: d,
                },
                d / 2,
                color,
            );
            title_x += d + px * 6;
        }
        p.label(
            title_x,
            top,
            line,
            t.title,
            c.fg,
            Style::Emphasis,
            room.saturating_sub(title_x - tx),
        );
        for (n, text) in body.into_iter().enumerate() {
            p.label(
                tx,
                top + (n + 1) * line,
                line,
                text,
                c.dim,
                Style::Body,
                room,
            );
        }
        // The close button, at the top left corner like Notification
        // Center's, on hover.
        if p.hovered(r) {
            let d = ch + ch / 6;
            let close = Rect {
                x: r.x.saturating_sub(d / 3),
                y: r.y.saturating_sub(d / 3),
                w: d,
                h: d,
            };
            p.round(close, d / 2, mix(bg, c.fg, 0.2));
            let s = d / 2;
            p.symbol(
                "xmark",
                close.x + (d - s) / 2,
                close.y + (d - s) / 2,
                s,
                c.fg,
                crate::symbols::Weight::Semibold,
            );
            p.hit(close, toast_hit(i, ToastPart::Close));
        }
        p.frame.set_motion(255, (0, 0));
        y += h + px * 10;
    }
}

/// The palette's box: a text field (with a cursor at byte `cursor`)
/// over a list of (title, keys or detail) rows. `label`: a question
/// shown instead of rows. Clicking a row: `row_hit(i)`; beside the box:
/// `outside`.
#[allow(clippy::too_many_arguments)]
/// What the palette lists: its placeholder and the icon of rows that have
/// none of their own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PaletteMode {
    Commands,
    Places,
    Keys,
    Ask,
    /// Saved sessions of agents.
    Sessions,
    /// Issues, pull requests and branches.
    Sources,
    /// Go To: whatever there is, in groups.
    Anything,
}

/// An SF Symbol for a source of new work, by its detail's first words.
fn source_symbol(detail: &str) -> &'static str {
    match detail.split([' ', ',']).next() {
        Some("issue") => "smallcircle.filled.circle",
        Some("PR") => PULL_SYMBOL,
        Some("branch") => "arrow.triangle.branch",
        _ => "magnifyingglass",
    }
}

/// An SF Symbol for a command palette title (by its words).
pub fn command_symbol(title: &str) -> &'static str {
    let t = title.to_lowercase();
    let has = |w: &str| t.contains(w);
    match () {
        // Quick commands: their own names could match anything below.
        _ if t.starts_with("run:") || has("quick command") || t.starts_with("edit command:") => {
            "bolt"
        }
        _ if has("in editor") => "doc.text",
        _ if has("browser tab") => "globe",
        _ if has("reset settings") => "arrow.counterclockwise",
        _ if has("what's new") => "sparkles",
        _ if has("schedule") => "calendar.badge.clock",
        _ if has("spending") => "chart.bar",
        _ if has("mcp, skills") => "puzzlepiece.extension",
        _ if has("helpers") => "person.2",
        _ if has("resources") => "cpu",
        _ if has("review conflicts") => CONFLICT_SYMBOL,
        _ if has("another app") => "arrow.up.forward.app",
        _ if has("to sleep") => "moon.zzz",
        _ if has("dictation") => "mic",
        _ if has("keep awake") => "cup.and.saucer",
        _ if has("listening ports") => "network",
        _ if has("welcome") => "hand.wave",
        _ if has("split right") || has("split left") => "rectangle.split.2x1",
        _ if has("split") => "rectangle.split.1x2",
        _ if has("new window") => "macwindow.badge.plus",
        _ if has("terminal mode") => "macwindow",
        _ if has("new tab") || has("terminal") => "plus.square.on.square",
        _ if has("space") && has("new") => "plus.rectangle.on.folder",
        _ if has("space") => "square.stack",
        _ if has("worktree") => "arrow.triangle.branch",
        _ if has("chat") => "bubble.left",
        _ if has("session") => "clock.arrow.circlepath",
        _ if has("undo") => "arrow.uturn.backward",
        _ if has("redo") => "arrow.uturn.forward",
        _ if has("close") || has("quit") => "xmark.square",
        _ if has("copy") => "doc.on.doc",
        _ if has("send") => "paperplane",
        _ if has("paste") => "doc.on.clipboard",
        _ if has("search") || has("find") || has("go to") => "magnifyingglass",
        _ if has("setting") || has("config") => "gearshape",
        _ if has("theme") || has("color") => "paintpalette",
        _ if has("font") || has("size") => "textformat.size",
        _ if has("zoom") || has("full screen") || has("fullscreen") => {
            "arrow.up.left.and.arrow.down.right"
        }
        _ if has("reload") || has("restart") => "arrow.clockwise",
        _ if has("agent") || has("claude") || has("codex") => "sparkles",
        _ if has("sidebar") => "sidebar.left",
        _ if has("tab") => "square.on.square",
        _ if has("scroll") || has("prompt") => "arrow.up.and.down",
        _ if has("clear") => "eraser",
        _ if has("keyboard") || has("shortcut") || has("key") => "keyboard",
        _ if has("window") => "macwindow",
        _ if has("plugin") => "puzzlepiece.extension",
        _ if has("machine") || has("ssh") => "server.rack",
        _ => "command",
    }
}

/// A row of the palette.
#[derive(Clone, Default)]
pub struct PaletteRow {
    /// The heading over it, when it starts a group.
    pub head: Option<String>,
    pub title: String,
    /// Keys, or where it is: at the right.
    pub detail: String,
    pub icon: Option<&'static crate::icons::Icon>,
    /// An SF Symbol for a row without an icon; None = the list's own.
    pub symbol: Option<&'static str>,
}

/// The command palette, like Spotlight: a large field with a magnifying
/// glass, then rows with an icon, the title and keys at the right; the
/// chosen row in the accent color.
#[allow(clippy::too_many_arguments)]
pub fn palette<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    query: &str,
    cursor: usize,
    label: Option<&str>,
    rows: &[PaletteRow],
    selected: usize,
    mode: PaletteMode,
    row_hit: &dyn Fn(usize) -> H,
    outside: H,
    inside: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, outside);
    // Headings are lines of the list like the rows.
    let mut lines: Vec<(usize, bool)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        lines.extend(row.head.is_some().then_some((i, true)));
        lines.push((i, false));
    }
    let visible = lines
        .len()
        .min(if lines.len() > rows.len() { 13 } else { 10 });
    let field_h = ch * 2 + ch / 2;
    let row_h = ch + ch * 2 / 3;
    let pad = px * 8;
    let label_h = if label.is_some() { row_h } else { 0 };
    let list_h = if visible > 0 {
        visible * row_h + 2 * pad
    } else {
        0
    };
    let box_w = (area.w * 62 / 100).clamp((cw * 40).min(area.w), (px * 680).max(cw * 40));
    let box_w = box_w.min(area.w.saturating_sub(2 * cw));
    let r = Rect {
        x: area.x + area.w.saturating_sub(box_w) / 2,
        y: area.y + (area.h * 16 / 100).min(ch * 8),
        w: box_w,
        h: field_h + label_h + list_h,
    };
    let bg = mix(c.chrome, c.fg, 0.03);
    p.panel_radius(r, bg, (field_h / 2).min(px * 24));
    p.hit(r, inside);
    // The field.
    let gs = ch;
    let gx = r.x + px * 18;
    p.symbol(
        "magnifyingglass",
        gx,
        r.y + (field_h - gs) / 2,
        gs,
        c.dim,
        crate::symbols::Weight::Medium,
    );
    let tx = gx + gs + px * 12;
    let room = (r.x + r.w).saturating_sub(tx + px * 18);
    // Long text shows its end around the cursor.
    let before: String = query[..cursor.min(query.len())].to_string();
    let mut skip = 0;
    let chars: Vec<char> = query.chars().collect();
    while skip < chars.len()
        && p.label_w(&before.chars().skip(skip).collect::<String>(), Style::Input) > room
    {
        skip += 1;
    }
    let shown: String = chars.iter().skip(skip).collect();
    if shown.is_empty() {
        let hint = match mode {
            PaletteMode::Commands => "Search commands",
            PaletteMode::Places => "Go to a space, tab or agent",
            PaletteMode::Anything => "Go to a tab, file, session or agent",
            PaletteMode::Sessions => "Search sessions",
            PaletteMode::Sources => "Search, or type a number or an address",
            PaletteMode::Keys => "Search keyboard shortcuts (⌥↩ changes one)",
            PaletteMode::Ask => "",
        };
        p.label(
            tx,
            r.y,
            field_h,
            hint,
            mix(bg, c.dim, 0.75),
            Style::Input,
            room,
        );
    } else {
        p.label(tx, r.y, field_h, &shown, c.fg, Style::Input, room);
    }
    let typed: String = before.chars().skip(skip).collect();
    let cx = tx + p.label_w(&typed, Style::Input);
    let caret_h = ch * 13 / 10;
    p.fill(
        Rect {
            // In the gap before the next letter, not on it.
            x: cx.saturating_sub(px),
            y: r.y + (field_h - caret_h) / 2,
            w: px * 2,
            h: caret_h,
        },
        c.tint,
    );
    let mut y = r.y + field_h;
    if visible > 0 || label.is_some() {
        p.fill(
            Rect {
                x: r.x + px * 16,
                y: y.saturating_sub(px),
                w: r.w.saturating_sub(px * 32),
                h: px,
            },
            mix(bg, c.fg, 0.12),
        );
    }
    if let Some(label) = label {
        let room = r.w.saturating_sub(px * 36);
        p.label(r.x + px * 18, y, row_h, label, c.dim, Style::Caption, room);
        y += row_h;
    }
    y += pad;
    let chosen = lines.iter().position(|l| *l == (selected, false));
    let first = (chosen.unwrap_or(0) + 1).saturating_sub(visible);
    let icon_s = p.icon_px();
    for &(i, heading) in lines.iter().skip(first).take(visible) {
        let PaletteRow {
            head,
            title,
            detail: keys,
            icon,
            symbol,
        } = &rows[i];
        if let Some(head) = head.as_ref().filter(|_| heading) {
            let (x, room) = (r.x + px * 18, r.w.saturating_sub(px * 36));
            p.label(x, y + px * 2, row_h, head, c.dim, Style::Caption, room);
            y += row_h;
            continue;
        }
        let row = Rect {
            x: r.x + pad,
            y,
            w: r.w.saturating_sub(2 * pad),
            h: row_h,
        };
        let on = i == selected;
        let rad = p.radius() + px * 2;
        if on {
            p.round(row, rad, c.tint);
        } else if p.hovered(row) {
            p.round(row, rad, c.hover);
        }
        let (fg, second) = if on {
            (c.on_tint, mix(c.tint, c.on_tint, 0.8))
        } else {
            (c.fg, c.dim)
        };
        let ix = row.x + px * 10;
        if let Some(icon) = icon {
            p.icon(ix, y + row_h.saturating_sub(icon_s) / 2, icon_s, icon, fg);
        } else {
            let sym = match mode {
                _ if symbol.is_some() => symbol.unwrap_or_default(),
                PaletteMode::Commands => command_symbol(title),
                PaletteMode::Places | PaletteMode::Anything => "square.stack",
                PaletteMode::Sessions => "bubble.left",
                PaletteMode::Sources => source_symbol(keys),
                PaletteMode::Keys => "keyboard",
                PaletteMode::Ask => "text.cursor",
            };
            let s = p.symbol_px();
            p.symbol(
                sym,
                ix + icon_s.saturating_sub(s) / 2,
                y + row_h.saturating_sub(s) / 2,
                s,
                if on { c.on_tint } else { c.dim },
                crate::symbols::Weight::Regular,
            );
        }
        let lx = ix + icon_s + px * 10;
        let mut right = row.x + row.w - px * 10;
        if !keys.is_empty() {
            // What the title leaves, but at least a third.
            let end = lx + p.label_w(title, Style::Emphasis) + cw * 2;
            let room = right.saturating_sub(end).max(row.w / 3);
            let kw = p.label_w(keys, Style::Body).min(room);
            p.label(right - kw, y, row_h, keys, second, Style::Body, kw + 1);
            right = right.saturating_sub(kw + cw * 2);
        }
        let style = if on { Style::Emphasis } else { Style::Body };
        p.label(lx, y, row_h, title, fg, style, right.saturating_sub(lx));
        p.hit(row, row_hit(i));
        y += row_h;
    }
}

/// A row of the settings screen.
pub struct SettingRow<'a> {
    pub title: &'a str,
    pub help: &'a str,
    pub value: &'a str,
    pub kind: &'a crate::settings::Kind,
}

/// What a click on the settings screen does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SetHit {
    Section(usize),
    /// Select a row.
    Row(usize),
    /// Change row `0` by `1` steps.
    Step(usize, i32),
    /// Use theme card `0` (the Themes section).
    Theme(usize),
    /// Quick command `0` in the Commands section.
    Command(usize, CmdAct),
    /// The Commands section's New Command… button.
    NewCommand,
    /// Something in the Shortcuts section.
    Keys(crate::shortcuts::view::Hit),
}

/// What a quick command's row in Settings was clicked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CmdAct {
    Select,
    Edit,
    Delete,
}

/// A quick command in the Commands section of Settings.
pub struct CommandCard<'a> {
    pub name: &'a str,
    pub command: &'a str,
    /// Its hotkey as shown (⇧⌘T), or empty.
    pub keys: String,
    /// Where it runs ("New tab").
    pub place: &'static str,
}

/// A theme in the Themes section: its name and colors.
pub struct ThemeCard<'a> {
    pub name: &'a str,
    pub theme: &'a crate::config::Theme,
    /// The theme in use.
    pub current: bool,
}

/// Columns of the theme gallery (keys move by a row of this many).
pub const THEME_COLUMNS: usize = 3;

/// What the section of the settings screen shows.
pub enum SetBody<'a> {
    Rows(&'a [SettingRow<'a>]),
    /// The Themes section: a gallery of cards.
    Themes(&'a [ThemeCard<'a>]),
    /// The Commands section: the quick commands, each editable.
    Commands(&'a [CommandCard<'a>]),
    /// The Shortcuts section: every command with its keys.
    Keys(&'a crate::shortcuts::view::List<'a>),
}

/// The settings screen: sections on the left, options with their
/// controls (switch, ‹ choice ›, − number +) on the right, and buttons
/// at the bottom. Returns how many lines of the Shortcuts list fit.
#[allow(clippy::too_many_arguments)]
pub fn settings<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    sections: &[&str],
    section: usize,
    body: &SetBody,
    selected: usize,
    top: &mut usize,
    hit: &dyn Fn(SetHit) -> H,
    footer: &[(&str, H)],
    outside: H,
    inside: H,
) -> usize {
    use crate::settings::Kind as K;
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, outside);
    // Like System Settings: a sidebar of colored icon tiles, the section's
    // title, then its options in a rounded group with separators.
    let w = (area.w * 9 / 10).min(px * 820).max(cw * 40).min(area.w);
    let h = (area.h * 9 / 10).min(px * 620).min(area.h);
    let r = Rect {
        x: area.x + area.w.saturating_sub(w) / 2,
        y: area.y + area.h.saturating_sub(h) / 2,
        w,
        h,
    };
    let bg = mix(c.chrome, c.fg, 0.02);
    p.panel_radius(r, bg, px * 18);
    p.hit(r, inside);
    let white = 0xffffff;
    // Sidebar.
    let side_w = (px * 200).min(w / 3);
    let side = Rect {
        x: r.x + px * 8,
        y: r.y + px * 8,
        w: side_w - px * 8,
        h: r.h.saturating_sub(px * 16),
    };
    p.round(side, px * 12, mix(bg, c.fg, 0.035));
    let item_h = ch + ch / 2;
    let tile = ch + ch / 8;
    let mut sy = side.y + px * 12;
    for (i, title) in sections.iter().enumerate() {
        let row = Rect {
            x: side.x + px * 6,
            y: sy,
            w: side.w.saturating_sub(px * 12),
            h: item_h,
        };
        let on = i == section;
        let rad = p.radius();
        if on {
            p.round(row, rad, c.tint);
        } else if p.hovered(row) {
            p.round(row, rad, c.hover);
        }
        let (sym, color) = section_icon(title);
        let tr = Rect {
            x: row.x + px * 6,
            y: row.y + (item_h - tile) / 2,
            w: tile,
            h: tile,
        };
        p.round(tr, tile / 4, color);
        let s = tile * 7 / 10;
        p.symbol(
            sym,
            tr.x + (tile - s) / 2,
            tr.y + (tile - s) / 2,
            s,
            white,
            crate::symbols::Weight::Medium,
        );
        let tx = tr.x + tile + px * 8;
        p.label(
            tx,
            row.y,
            item_h,
            title,
            if on { c.on_tint } else { c.fg },
            Style::Body,
            row.x + row.w - tx,
        );
        p.hit(row, hit(SetHit::Section(i)));
        sy += item_h + px * 2;
    }
    // Content.
    let cx = side.x + side.w + px * 20;
    let right = r.x + r.w - px * 20;
    let foot_h = ch * 2 + ch / 2;
    let title_h = ch * 2 + ch / 2;
    let name = sections.get(section).copied().unwrap_or("");
    p.label(
        cx,
        r.y + px * 8,
        title_h,
        name,
        c.fg,
        Style::Title,
        right.saturating_sub(cx),
    );
    let group_top = r.y + px * 8 + title_h;
    let group_bottom = (r.y + r.h).saturating_sub(foot_h);
    let content = Rect {
        x: cx,
        y: group_top,
        w: right.saturating_sub(cx),
        h: group_bottom.saturating_sub(group_top),
    };
    let mut fitted = 0;
    let rows: &[SettingRow] = match body {
        SetBody::Rows(rows) => rows,
        SetBody::Themes(cards) => {
            theme_gallery(p, content, cards, selected, hit);
            &[]
        }
        SetBody::Commands(list) => {
            command_list(p, content, list, selected, hit);
            &[]
        }
        SetBody::Keys(list) => {
            let hit = |h| hit(SetHit::Keys(h));
            fitted = crate::shortcuts::view::draw(p, content, list, selected, &hit);
            &[]
        }
    };
    let row_h = ch * 2 + ch / 2;
    let visible = (group_bottom.saturating_sub(group_top) / row_h).max(1);
    let first = crate::settings::top_row(*top, selected, visible);
    let first = first.min(rows.len().saturating_sub(visible));
    let shown = rows.len().saturating_sub(first).min(visible);
    if !rows.is_empty() {
        (*top, fitted) = (first, visible);
    }
    let group = Rect {
        x: cx,
        y: group_top,
        w: right.saturating_sub(cx),
        h: shown * row_h,
    };
    let card = mix(bg, c.fg, 0.05);
    if shown > 0 {
        p.round(group, px * 10, card);
    }
    let inner_l = group.x + px * 14;
    let inner_r = group.x + group.w - px * 14;
    let mut y = group.y;
    for (n, (i, row)) in rows
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .enumerate()
    {
        let rr = Rect {
            x: group.x,
            y,
            w: group.w,
            h: row_h,
        };
        let rad = px * 10;
        if i == selected {
            p.round_alpha(rr, rad, c.fg, 16);
        } else if p.hovered(rr) {
            p.round_alpha(rr, rad, c.fg, 9);
        }
        if n > 0 {
            p.fill(
                Rect {
                    x: inner_l,
                    y,
                    w: inner_r - inner_l,
                    h: px,
                },
                mix(card, c.fg, 0.1),
            );
        }
        p.hit(rr, hit(SetHit::Row(i)));
        // The control, right-aligned.
        let ctrl_left = match row.kind {
            K::Bool => {
                let on = row.value == "on";
                let sw_h = ch + ch / 8;
                let sw = Rect {
                    x: inner_r - (sw_h * 2 - sw_h / 4),
                    y: y + (row_h - sw_h) / 2,
                    w: sw_h * 2 - sw_h / 4,
                    h: sw_h,
                };
                p.switch(sw, on);
                p.hit(sw, hit(SetHit::Step(i, 1)));
                sw.x
            }
            K::Text(empty) => {
                // A capsule with a pencil: a click asks for the text.
                let value = if row.value.is_empty() {
                    empty
                } else {
                    row.value
                };
                let (vw, bh) = (p.label_w(value, Style::Body).min(px * 180), ch + ch / 3);
                let sz = p.symbol_px() * 3 / 4;
                let total = vw + sz + px * 30;
                let b = Rect {
                    x: inner_r.saturating_sub(total),
                    y: y + (row_h - bh) / 2,
                    w: total,
                    h: bh,
                };
                let lit = if p.hovered(b) { 0.2 } else { 0.1 };
                p.round(b, bh / 2, mix(card, c.fg, lit));
                p.label(b.x + px * 12, b.y, bh, value, c.fg, Style::Body, vw + 1);
                p.symbol(
                    "pencil",
                    b.x + px * 20 + vw,
                    b.y + (bh - sz) / 2,
                    sz,
                    c.fg,
                    crate::symbols::Weight::Semibold,
                );
                p.hit(b, hit(SetHit::Step(i, 1)));
                b.x
            }
            K::Choice(_) | K::Number { .. } => {
                // A pop-up-like capsule: ‹ value › (or − value +).
                let (minus, plus) = match row.kind {
                    K::Choice(_) => ("chevron.left", "chevron.right"),
                    _ => ("minus", "plus"),
                };
                let value = if row.value.is_empty() {
                    "None"
                } else {
                    row.value
                };
                let vw = p.label_w(value, Style::Body).min(px * 180);
                let bh = ch + ch / 3;
                let bw = bh + px * 4;
                let total = vw + 2 * bw + px * 20;
                let capsule = Rect {
                    x: inner_r.saturating_sub(total),
                    y: y + (row_h - bh) / 2,
                    w: total,
                    h: bh,
                };
                p.round(capsule, bh / 2, mix(card, c.fg, 0.1));
                let less = Rect {
                    x: capsule.x,
                    w: bw,
                    ..capsule
                };
                let more = Rect {
                    x: capsule.x + capsule.w - bw,
                    w: bw,
                    ..capsule
                };
                for (b, sym, d) in [(less, minus, -1), (more, plus, 1)] {
                    if p.hovered(b) {
                        p.round(b, bh / 2, mix(card, c.fg, 0.2));
                    }
                    let sz = p.symbol_px() * 3 / 4;
                    p.symbol(
                        sym,
                        b.x + (b.w - sz) / 2,
                        b.y + (b.h - sz) / 2,
                        sz,
                        c.fg,
                        crate::symbols::Weight::Semibold,
                    );
                    p.hit(b, hit(SetHit::Step(i, d)));
                }
                let vx = capsule.x + bw + px * 10;
                p.label(vx, capsule.y, bh, value, c.fg, Style::Body, vw + 1);
                capsule.x
            }
        };
        let room = ctrl_left.saturating_sub(inner_l + cw);
        let line = row_h / 2;
        if row.help.is_empty() {
            p.label(inner_l, y, row_h, row.title, c.fg, Style::Body, room);
        } else {
            p.label(
                inner_l,
                y + row_h / 2 - line + px * 3,
                line,
                row.title,
                c.fg,
                Style::Body,
                room,
            );
            p.label(
                inner_l,
                y + row_h / 2 - px,
                line,
                row.help,
                c.dim,
                Style::Caption,
                room,
            );
        }
        y += row_h;
    }
    if rows.len() > visible {
        let edge = Rect {
            w: group.w + px * 7,
            ..group
        };
        let more = (rows.len() - visible) * row_h;
        scroll_bar(p, edge, group, first * row_h, more);
    }
    // Footer: key hints, then buttons (the last one the default).
    let fy = (r.y + r.h).saturating_sub(foot_h);
    let bh = ch + ch / 3;
    let by = fy + (foot_h - bh) / 2;
    // Buttons never reach past the content's left edge into the sidebar:
    // tighter padding first, then the widest of the others give way (cut
    // with …) so short ones stay whole; the last (the default) keeps its
    // width.
    let gap = px * 8;
    let gaps = gap * footer.len().saturating_sub(1);
    let room = right.saturating_sub(cx).saturating_sub(gaps);
    let label_ws: Vec<usize> = footer
        .iter()
        .map(|(l, _)| p.label_w(l, Style::Body))
        .collect();
    let pad = if label_ws.iter().map(|w| w + px * 28).sum::<usize>() <= room {
        px * 28
    } else {
        px * 16
    };
    let mut widths: Vec<usize> = label_ws.iter().map(|w| w + pad).collect();
    if widths.iter().sum::<usize>() > room
        && let Some((last, rest)) = widths.split_last_mut()
        && !rest.is_empty()
    {
        let budget = room.saturating_sub(*last);
        // The largest cap with sum(min(w, cap)) <= budget.
        let mut sorted: Vec<usize> = rest.to_vec();
        sorted.sort_unstable();
        let mut cap = 0;
        let mut left = budget;
        for (i, w) in sorted.iter().enumerate() {
            let n = sorted.len() - i;
            if w * n <= left {
                left -= w;
                cap = *w;
            } else {
                cap = left / n;
                break;
            }
        }
        for w in rest.iter_mut() {
            *w = (*w).min(cap);
        }
        *last = (*last).min(room);
    }
    let mut x = right;
    for (n, (label, h)) in footer.iter().rev().enumerate() {
        let bw = widths[footer.len() - 1 - n];
        x = x.saturating_sub(bw);
        let b = Rect {
            x,
            y: by,
            w: bw,
            h: bh,
        };
        let primary = n == 0;
        let over = p.hovered(b);
        let fill = match (primary, over) {
            (true, false) => c.tint,
            (true, true) => mix(c.tint, white, 0.15),
            (false, false) => mix(bg, c.fg, 0.1),
            (false, true) => mix(bg, c.fg, 0.17),
        };
        p.round(b, bh / 2, fill);
        let tc = if primary { c.on_tint } else { c.fg };
        p.label(
            b.x + pad / 2,
            b.y,
            bh,
            label,
            tc,
            Style::Body,
            bw.saturating_sub(pad),
        );
        p.hit(b, h.clone());
        x = x.saturating_sub(gap);
    }
    // Key hints only when they fit whole (a cut hint helps nobody).
    let hints = match body {
        SetBody::Rows(_) => "↑↓ choose\u{2003} ←→ change\u{2003} ⇥ section\u{2003} esc close",
        SetBody::Themes(_) => "arrows choose\u{2003} ↩ use\u{2003} ⇥ section\u{2003} esc close",
        SetBody::Commands(_) | SetBody::Keys(_) => "↑↓ choose\u{2003} ⇥ section\u{2003} esc close",
    };
    let room = x.saturating_sub(cx + cw);
    if p.label_w(hints, Style::Caption) <= room {
        p.label(
            cx,
            fy,
            foot_h,
            hints,
            mix(bg, c.dim, 0.8),
            Style::Caption,
            room,
        );
    }
    fitted
}

/// The colored icon tile of a settings section (System Settings style).
/// Theme cards in a grid, each a small terminal in its colors (a prompt,
/// output, the palette) with the name under it; the row of `selected`
/// stays in view.
fn theme_gallery<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    cards: &[ThemeCard],
    selected: usize,
    hit: &dyn Fn(SetHit) -> H,
) {
    let c = p.c;
    let (ch, px) = (p.ch(), p.px());
    let cols = THEME_COLUMNS;
    let gap = px * 14;
    let card_w = area.w.saturating_sub(gap * (cols - 1)) / cols;
    let preview_h = ch * 4 + ch / 2;
    let name_h = ch + ch / 2;
    let cell_h = preview_h + name_h + gap / 2;
    let visible = (area.h / cell_h.max(1)).max(1);
    let sel_row = selected / cols;
    let first = sel_row.saturating_sub(visible - 1);
    for (i, card) in cards.iter().enumerate().skip(first * cols) {
        let (row, col) = (i / cols - first, i % cols);
        if row >= visible {
            break;
        }
        let x = area.x + col * (card_w + gap);
        let y = area.y + row * cell_h;
        let r = Rect {
            x,
            y,
            w: card_w,
            h: preview_h,
        };
        let t = card.theme;
        let accent = t.accent.unwrap_or(c.tint);
        let rad = px * 10;
        // The one in use and the selected one get a ring.
        let ring = if card.current {
            Some(accent)
        } else if i == selected {
            Some(mix(c.chrome, c.fg, 0.45))
        } else if p.hovered(r) {
            Some(mix(c.chrome, c.fg, 0.25))
        } else {
            None
        };
        match ring {
            Some(edge) => p.ring(r, rad, px * 2, edge, t.background),
            None => p.round(r, rad, t.background),
        }
        // A prompt, a command's output and the palette.
        let pad = px * 10;
        let line = ch;
        let mut lx = r.x + pad;
        let ly = r.y + pad;
        let room = r.w.saturating_sub(pad * 2);
        for (text, color) in [
            ("~/ring", t.palette[4]),
            (" main", t.palette[5]),
            (" ❯", accent),
        ] {
            let end = r.x + r.w - pad;
            if lx >= end {
                break;
            }
            p.label(lx, ly, line, text, color, Style::Body, end - lx);
            lx += p.label_w(text, Style::Body);
        }
        p.label(
            r.x + pad,
            ly + line,
            line,
            "cargo test",
            t.foreground,
            Style::Body,
            room,
        );
        let mut ox = r.x + pad;
        for (text, color) in [
            ("ok ", t.palette[2]),
            ("warn ", t.palette[3]),
            ("error", t.palette[1]),
        ] {
            let end = r.x + r.w - pad;
            if ox >= end {
                break;
            }
            p.label(ox, ly + line * 2, line, text, color, Style::Body, end - ox);
            ox += p.label_w(text, Style::Body);
        }
        // Palette swatches along the bottom.
        let sw = (room / 8).max(px * 4);
        let sh = px * 6;
        let sy = r.y + r.h - pad - sh;
        for k in 0..8 {
            let s = Rect {
                x: r.x + pad + k * sw,
                y: sy,
                w: sw.saturating_sub(px * 2),
                h: sh,
            };
            p.round(s, px * 2, t.palette[k + 8 * usize::from(k == 0)]);
        }
        // The name, with a check on the one in use.
        let ny = r.y + r.h + px * 2;
        let mut nx = r.x + px * 4;
        if card.current {
            let sz = p.symbol_px() * 3 / 4;
            p.symbol(
                "checkmark.circle.fill",
                nx,
                ny + (name_h - sz) / 2,
                sz,
                accent,
                crate::symbols::Weight::Semibold,
            );
            nx += sz + px * 6;
        }
        p.label(
            nx,
            ny,
            name_h,
            card.name,
            if card.current { c.fg } else { c.dim },
            Style::Body,
            (r.x + r.w).saturating_sub(nx),
        );
        p.hit(
            Rect {
                h: preview_h + name_h,
                ..r
            },
            hit(SetHit::Theme(i)),
        );
    }
}

/// The Commands section: a New Command… button, then a row per quick
/// command (name, hotkey, the command and where it runs) with a pencil
/// and a trash can; an empty list says what they are.
fn command_list<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    list: &[CommandCard],
    selected: usize,
    hit: &dyn Fn(SetHit) -> H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    // New Command… at the top right, an accent capsule.
    let label = "New Command…";
    let bh = ch + ch / 2;
    let bw = p.label_w(label, Style::Emphasis) + px * 32;
    let b = Rect {
        x: (area.x + area.w).saturating_sub(bw),
        y: area.y,
        w: bw,
        h: bh,
    };
    let fill = if p.hovered(b) {
        mix(c.tint, c.fg, 0.12)
    } else {
        c.tint
    };
    p.round(b, bh / 2, fill);
    let tw = p.label_w(label, Style::Emphasis);
    p.label(
        b.x + (b.w - tw) / 2,
        b.y,
        bh,
        label,
        c.on_tint,
        Style::Emphasis,
        b.w,
    );
    p.hit(b, hit(SetHit::NewCommand));
    let hint = if list.is_empty() {
        "No quick commands yet. One runs a command in a new tab, a split, this terminal or the background, with a hotkey if you like."
    } else {
        "↵ edit\u{2003} ⌫ delete\u{2003} N new"
    };
    let room = b.x.saturating_sub(area.x + cw);
    p.label(area.x, area.y, bh, hint, c.dim, Style::Caption, room);
    if list.is_empty() {
        return;
    }
    let top = area.y + bh + ch / 2;
    let row_h = ch * 3;
    let visible = ((area.y + area.h).saturating_sub(top) / row_h).max(1);
    let first = selected.saturating_sub(visible - 1);
    let shown = list.len().saturating_sub(first).min(visible);
    let group = Rect {
        x: area.x,
        y: top,
        w: area.w,
        h: shown * row_h,
    };
    let rad = p.radius() + px * 4;
    p.round(group, rad, mix(c.chrome, c.fg, 0.05));
    for (k, (i, cmd)) in list
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .enumerate()
    {
        let row = Rect {
            x: group.x,
            y: top + k * row_h,
            w: group.w,
            h: row_h,
        };
        if i == selected {
            p.round(row, rad, c.selected);
        } else if p.hovered(row) {
            p.round(row, rad, c.hover);
        }
        p.hit(row, hit(SetHit::Command(i, CmdAct::Select)));
        if k > 0 {
            p.fill(
                Rect {
                    x: row.x + px * 16,
                    y: row.y,
                    w: row.w.saturating_sub(px * 32),
                    h: px,
                },
                mix(c.chrome, c.fg, 0.1),
            );
        }
        let s = p.symbol_px();
        let ix = row.x + px * 14;
        p.symbol(
            "bolt.fill",
            ix,
            row.y + (row_h / 2).saturating_sub(s) / 2 + px * 2,
            s,
            c.tint,
            crate::symbols::Weight::Medium,
        );
        // Buttons at the right: pencil, trash.
        let bs = ch + ch / 3;
        let by = row.y + (row_h - bs) / 2;
        let del_x = (row.x + row.w).saturating_sub(bs + px * 12);
        let edit_x = del_x.saturating_sub(bs + px * 4);
        p.icon_button(
            edit_x,
            by,
            bs,
            "pencil",
            "✎",
            c.dim,
            hit(SetHit::Command(i, CmdAct::Edit)),
        );
        p.icon_button(
            del_x,
            by,
            bs,
            "trash",
            "×",
            c.dim,
            hit(SetHit::Command(i, CmdAct::Delete)),
        );
        let tx = ix + s + px * 10;
        let mut text_right = edit_x.saturating_sub(px * 12);
        let half = row_h / 2;
        if !cmd.keys.is_empty() {
            let kw = p.label_w(&cmd.keys, Style::Body);
            p.label(
                text_right.saturating_sub(kw),
                row.y + px * 4,
                half,
                &cmd.keys,
                c.dim,
                Style::Body,
                kw + 1,
            );
            text_right = text_right.saturating_sub(kw + cw * 2);
        }
        p.label(
            tx,
            row.y + px * 4,
            half,
            cmd.name,
            c.fg,
            Style::Emphasis,
            text_right.saturating_sub(tx),
        );
        let detail = format!("{}  ·  {}", cmd.command, cmd.place);
        p.label(
            tx,
            row.y + half - px * 2,
            half,
            &detail,
            c.dim,
            Style::Caption,
            edit_x.saturating_sub(tx + px * 12),
        );
    }
}

use crate::settings::DICTATION;

fn section_icon(title: &str) -> (&'static str, u32) {
    match title {
        "Commands" => ("bolt.fill", 0xffd60a),
        "Shortcuts" => ("keyboard.fill", 0x32ade6),
        "General" => ("gearshape.fill", 0x8e8e93),
        "Appearance" | "Look" => ("paintbrush.fill", 0xbf5af2),
        "Themes" => ("swatchpalette.fill", 0xff375f),
        "Layout" | "Window" => ("macwindow", 0x0a84ff),
        "Status Bar" => ("menubar.rectangle", 0x30d158),
        "Usage" => ("gauge.with.dots.needle.67percent", 0x64d2ff),
        "Agents" => ("sparkles", 0xff9f0a),
        "Worktrees" => ("arrow.triangle.branch", 0x34c759),
        DICTATION => ("mic.fill", 0xff453a),
        "Cursor" => ("character.cursor.ibeam", 0x5e5ce6),
        "Terminal" => ("terminal.fill", 0x636366),
        "Editor" => ("square.and.pencil", 0x34c759),
        _ => ("gearshape.fill", 0x8e8e93),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::sidebar::{self, AgentInfo, BackgroundInfo, SpaceInfo};

    /// Writes a frame as PNG when RING_SNAPSHOT_DIR is set, to look at.
    pub fn snapshot(name: &str, buf: &[u32], w: usize, h: usize) {
        let Ok(dir) = std::env::var("RING_SNAPSHOT_DIR") else {
            return;
        };
        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(file, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let bytes: Vec<u8> = buf
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .collect();
        writer.write_image_data(&bytes).unwrap();
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum T {
        None,
        Row(String),
        Tab(usize, bool),
        New,
        Foot(&'static str),
    }

    fn rows() -> Vec<sidebar::Row<u8, u8>> {
        let spaces = vec![
            SpaceInfo {
                name: "ring".into(),
                fields: vec![("branch".into(), "feat/herdr".into())],
                at: 1u8,
                current: true,
                mark: None,
                tabs: vec![
                    sidebar::TabInfo {
                        window: 1,
                        title: "claude".into(),
                        current: true,
                        mark: None,
                        icon: "claude".into(),
                        detail: "working".into(),
                        panes: vec![],
                        expanded: true,
                    },
                    sidebar::TabInfo {
                        window: 1,
                        title: "split".into(),
                        current: false,
                        mark: None,
                        icon: String::new(),
                        detail: String::new(),
                        panes: vec![
                            sidebar::PaneInfo {
                                id: 3u8,
                                title: "codex".into(),
                                icon: "codex".into(),
                                detail: "working".into(),
                                mark: None,
                                focused: true,
                            },
                            sidebar::PaneInfo {
                                id: 4u8,
                                title: "zsh".into(),
                                icon: String::new(),
                                detail: String::new(),
                                mark: None,
                                focused: false,
                            },
                        ],
                        expanded: true,
                    },
                ],
                expanded: true,
                child: false,
            },
            SpaceInfo {
                name: "api".into(),
                fields: vec![
                    ("branch".into(), "main".into()),
                    ("pinned".into(), "pinned".into()),
                ],
                at: 2,
                current: false,
                mark: Some("●"),
                tabs: vec![],
                expanded: false,
                child: true,
            },
        ];
        let agents = vec![
            AgentInfo {
                state: "blocked".into(),
                app: "claude".into(),
                place: "api · zsh".into(),
                progress: None,
                at: Click::Pane(2u8, 7u8),
                fields: Vec::new(),
                key: "t1".into(),
                pinned: Some(0),
                parent: None,
            },
            AgentInfo {
                state: "working".into(),
                app: "codex".into(),
                place: "ring".into(),
                progress: Some(40),
                at: Click::Pane(1, 8),
                fields: Vec::new(),
                key: "t2".into(),
                pinned: None,
                // A helper of t1: drawn in under it.
                parent: Some("t1".into()),
            },
            AgentInfo {
                state: "done".into(),
                app: "pi".into(),
                place: "ring".into(),
                progress: None,
                at: Click::Pane(1, 9),
                fields: Vec::new(),
                key: "t3".into(),
                pinned: None,
                parent: None,
            },
        ];
        let bg = vec![BackgroundInfo {
            id: "t9".into(),
            label: "web server".into(),
            place: "~".into(),
        }];
        sidebar::build(&spaces, &agents, &bg, &[], &sidebar::Layouts::default())
    }

    /// The theme snapshots use: `RING_SNAPSHOT_THEME` (to look at light
    /// themes), else ring.
    fn theme() -> Theme {
        let name = std::env::var("RING_SNAPSHOT_THEME").unwrap_or_else(|_| "ringmaster".into());
        crate::config::Theme::builtin(&name).unwrap()
    }

    #[test]
    fn text_on_the_accent_stays_readable() {
        assert_eq!(on(0xeab843), 0x16130c, "dark text on gold");
        assert_eq!(on(0x0a84ff), 0xffffff, "white on the system blue");
        let c = Colors::of(&crate::config::Theme::ringmaster());
        assert_eq!((c.tint, c.on_tint), (0xeab843, 0x16130c));
    }

    #[test]
    fn sidebar_draws_cards_and_records_hits() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 32, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let c = Colors::of(&theme);
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut rows = rows();
        crate::sidebar::show_archived(&mut rows, 1);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c,
            hover: None,
            tick: 3,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect { x: 0, y: 0, w, h };
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        let footer = [
            ("+ Space", T::Foot("space")),
            ("Settings", T::Foot("settings")),
        ];
        sidebar(
            &mut p,
            area,
            &rows,
            &footer,
            &to_hit,
            T::None,
            &mut Scroll::default(),
        );
        let hits = std::mem::take(&mut p.hits);
        assert_eq!(hits[0].1, T::None, "the whole sidebar first");
        let rows_hit: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(rows_hit.contains(&&T::Row("NewSpace".into())), "SPACES +");
        let hit_for = |label: &str| {
            hits.iter()
                .find(|(_, hit)| *hit == T::Row(label.into()))
                .unwrap()
                .0
        };
        let (archived, new_space) = (hit_for("Archived"), hit_for("NewSpace"));
        assert!(archived.w > 0 && archived.x + archived.w <= new_space.x);
        let history = hit_for("AgentActivity");
        let plus = hit_for("NewAgent");
        assert!(history.w > 0 && history.x + history.w <= plus.x);
        assert!(
            rows_hit.contains(&&T::Row("Pane(2, 7)".into())),
            "agent card"
        );
        assert!(rows_hit.contains(&&T::Foot("settings")));
        // The blocked agent card is tinted red.
        let card = hits
            .iter()
            .find(|h| h.1 == T::Row("Pane(2, 7)".into()))
            .unwrap()
            .0;
        let px = buf[(card.y + card.h / 2) * w + card.x + card.w / 2];
        let red = (px >> 16) & 0xff;
        let green = (px >> 8) & 0xff;
        assert!(red > green + 10, "blocked card is red-tinted: {px:06x}");
        snapshot("sidebar", &buf, w, h);
    }

    #[test]
    fn a_sidebar_of_any_width_draws() {
        // Folding slides it shut through every width, down to nothing.
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (full, h) = (r.ui_w * 32, r.ui_h * 34);
        let mut rows = rows();
        crate::sidebar::show_archived(&mut rows, 1);
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        let footer = [
            ("Go To", T::Foot("goto")),
            ("Settings", T::Foot("settings")),
        ];
        let mut buf = vec![0u32; full * h];
        for w in (0..full).step_by(9) {
            for glass in [false, true] {
                let mut frame = Frame::pixels(&mut buf, full, h);
                let mut p = Painter {
                    clip: None,
                    r: &mut r,
                    frame: &mut frame,
                    c: Colors::of(&theme()),
                    hover: Some((w as f64 / 2.0, h as f64 / 2.0)),
                    tick: 0,
                    hits: Vec::new(),
                    glass,
                };
                let area = Rect { x: 0, y: 0, w, h };
                sidebar(
                    &mut p,
                    area,
                    &rows,
                    &footer,
                    &to_hit,
                    T::None,
                    &mut Scroll::default(),
                );
            }
        }
    }

    /// A sidebar with the Tools (folded or not) over `rows()`, `up` pixels
    /// scrolled, the mouse at `hover`: its hits, where the rows are, and
    /// the picture.
    #[allow(clippy::type_complexity)]
    fn tools_sidebar(
        name: &str,
        folded: bool,
        lines: usize,
        up: f64,
        hover: Option<(f64, f64)>,
    ) -> (Vec<(Rect, T)>, Vec<(usize, Rect)>, Rect) {
        use crate::engine::action::Action;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 31, r.ui_h * lines);
        let mut buf = vec![0u32; w * h];
        let mut all = sidebar::tools(crate::tools::DEFAULT, folded, &|a| match a {
            Action::ReviewChanges(_) => "⌥⌘V".into(),
            Action::PullRequest(_) => "⌥⌘P".into(),
            Action::Resources(_) => "⌥⌘E".into(),
            _ => String::new(),
        });
        all.extend(rows());
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme()),
            hover,
            tick: 3,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect { x: 0, y: 0, w, h };
        let footer = [
            ("Go To", T::Foot("goto")),
            ("Settings", T::Foot("settings")),
        ];
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        let mut scroll = Scroll {
            top: up,
            ..Scroll::default()
        };
        let drawn = super::sidebar(&mut p, area, &all, &footer, &to_hit, T::None, &mut scroll);
        let hits = std::mem::take(&mut p.hits);
        snapshot(name, &buf, w, h);
        (hits, drawn, area)
    }

    #[test]
    fn a_long_settings_list_stays_where_the_wheel_left_it() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (1500, 1100);
        let mut buf = vec![0u32; w * h];
        let cfg = crate::config::Config::default();
        let all = crate::settings::sections(Vec::new(), Vec::new(), Vec::new());
        let (section, first) = crate::settings::tools_at(&all).unwrap();
        let values: Vec<String> = all[section]
            .items
            .iter()
            .map(|i| crate::settings::current(&cfg, i.key))
            .collect();
        let rows: Vec<SettingRow> = all[section]
            .items
            .iter()
            .zip(&values)
            .map(|(i, value)| SettingRow {
                title: i.title,
                help: i.help,
                value,
                kind: &i.kind,
            })
            .collect();
        let titles: Vec<&str> = all.iter().map(|s| s.title).collect();
        let mut show = |selected: usize, top: &mut usize| {
            let mut frame = Frame::pixels(&mut buf, w, h);
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c: Colors::of(&theme()),
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            let area = Rect { x: 0, y: 0, w, h };
            let hit = |s| match s {
                SetHit::Row(i) => T::Tab(i, false),
                _ => T::None,
            };
            let body = SetBody::Rows(&rows);
            let done = [("Done", T::None)];
            let fit = settings(
                &mut p,
                area,
                &titles,
                section,
                &body,
                selected,
                top,
                &hit,
                &done,
                T::None,
                T::None,
            );
            let rows = p.hits.iter().filter_map(|(_, t)| match t {
                T::Tab(i, _) => Some(*i),
                _ => None,
            });
            (fit, rows.collect::<Vec<_>>())
        };
        // Customize…: from the first tool on.
        let mut top = first;
        let (fit, seen) = show(first, &mut top);
        assert!(fit < rows.len() && seen.len() == fit);
        assert_eq!(seen[0], first);
        // A click on the last row in view doesn't move the list.
        let was = top;
        let (_, again) = show(seen[fit - 1], &mut top);
        assert_eq!((top, again), (was, seen));
        snapshot("settings-tools", &buf, w, h);
    }

    #[test]
    fn the_tools_are_rows_over_the_spaces_and_fold() {
        let (hits, drawn, _) = tools_sidebar("sidebar-tools", false, 50, 0.0, None);
        let at = |s: &str| {
            hits.iter()
                .find(|(_, t)| *t == T::Row(s.into()))
                .map(|h| h.0)
        };
        let (heading, tool) = (at("ToggleTools"), at("Act(Schedules)"));
        let (heading, tool) = (heading.expect("heading"), tool.expect("a tool"));
        assert_eq!(heading.y + heading.h, tool.y);
        assert_eq!(tool.h, heading.h, "as compact as the others");
        assert!(at("NewSpace").unwrap().y > tool.y);
        assert!(drawn.iter().all(|(_, r)| r.h > 0), "all of it fits");
        let (hits, ..) = tools_sidebar("sidebar-tools-folded", true, 34, 0.0, None);
        let has = |s: &str| hits.iter().any(|(_, t)| *t == T::Row(s.into()));
        assert!(has("ToggleTools") && !has("Act(Schedules)"));
    }

    #[test]
    fn a_scrolled_sidebar_keeps_its_rows_and_hits_between_the_edges() {
        let (still, before, area) = tools_sidebar("sidebar-top", false, 24, 0.0, None);
        let foot = |hits: &[(Rect, T)]| {
            let found = hits.iter().find(|(_, t)| *t == T::Foot("settings"));
            found.expect("the footer").0
        };
        let up = 150;
        // The mouse on a row that has moved there.
        let (_, r) = before[8];
        let hover = (r.x as f64 + 20.0, (r.y - up) as f64 + 5.0);
        let (hits, after, _) = tools_sidebar("sidebar-scrolled", false, 24, up as f64, Some(hover));
        assert_eq!(foot(&hits), foot(&still), "the footer stays");
        assert_eq!(
            after.len(),
            before.len(),
            "rows out of sight keep their place"
        );
        assert_eq!((after[8].1.y, after[8].1.h), (r.y - up, r.h));
        assert_eq!((after[0].1.y, after[0].1.h), (area.y, 0));
        let bottom = foot(&hits).y;
        let last = after.last().unwrap().1;
        assert!(last.h == 0 && last.y <= bottom);
        for (r, t) in hits.iter().filter(|(_, t)| matches!(t, T::Row(_))) {
            assert!(r.h > 0 && r.y + r.h <= bottom, "{t:?} {r:?}");
        }
        // The top row under the mouse is the one that shows there.
        let top = hits.iter().rev();
        let mut top = top.filter(|(r, _)| r.contains(hover.0, hover.1));
        let tool = crate::tools::shown(crate::tools::DEFAULT)[7].action();
        let tool = T::Row(format!("{:?}", Click::<u8, u8>::Act(tool)));
        assert_eq!(top.next().map(|h| &h.1), Some(&tool));
        // Too far is as far as it goes: the last row whole.
        let (_, end, _) = tools_sidebar("sidebar-end", false, 24, 1e9, None);
        let last = end.last().unwrap().1;
        assert_eq!(last.h, before[8].1.h);
        assert!(last.y + last.h <= bottom);
    }

    #[test]
    fn a_tooltip_stays_beside_its_button() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 60, r.ui_h * 8);
        let mut buf = vec![0u32; w * h];
        let c = Colors::of(&theme());
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p: Painter<'_, '_, T> = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c,
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let all = Rect { x: 0, y: 0, w, h };
        p.fill(all, c.bg);
        let size = p.ch() * 5 / 4;
        for (x, y, symbol, words, keys) in [
            (4, 8, "plus", "New Terminal, Agent or Space", ""),
            (
                w - size - 4,
                8,
                "sidebar.right",
                "Show or Hide Files",
                "⇧⌘E",
            ),
            (w / 2, h - size - 4, "gearshape", "Settings", "⌘,"),
        ] {
            p.icon_button(x, y, size, symbol, "?", c.dim, T::New);
            p.hits.clear();
            let at = Rect {
                x,
                y,
                w: size,
                h: size,
            };
            tooltip(&mut p, all, at, words, keys);
            assert!(p.hits.is_empty(), "takes no clicks");
        }
        snapshot("tooltip", &buf, w, h);
        let words = buf.iter().filter(|px| **px == mix(c.bg, c.fg, 0.15));
        assert!(words.count() > size * size, "cards are drawn");
    }

    #[test]
    fn hovered_background_row_stays_clickable() {
        // The × shows under the mouse; the rest of the row must still
        // open the terminal (a press is always over a hovered row).
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 32, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let c = Colors::of(&theme());
        let mut frame = Frame::pixels(&mut buf, w, h);
        let rows = rows();
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        let area = Rect { x: 0, y: 0, w, h };
        // Where the row is: a first pass without hover.
        let row = {
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c,
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            sidebar(
                &mut p,
                area,
                &rows,
                &[],
                &to_hit,
                T::None,
                &mut Scroll::default(),
            );
            p.hits
                .iter()
                .find(|h| h.1 == T::Row("Terminal(\"t9\")".into()))
                .expect("background row")
                .0
        };
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c,
            hover: Some(((row.x + 4) as f64, (row.y + row.h / 2) as f64)),
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        sidebar(
            &mut p,
            area,
            &rows,
            &[],
            &to_hit,
            T::None,
            &mut Scroll::default(),
        );
        let top = |x: usize, y: usize| {
            p.hits
                .iter()
                .rev()
                .find(|h| h.0.contains(x as f64, y as f64))
                .map(|h| h.1.clone())
        };
        assert_eq!(
            top(row.x + 4, row.y + row.h / 2),
            Some(T::Row("Terminal(\"t9\")".into())),
            "row opens the terminal"
        );
        assert_eq!(
            top(row.x + row.w - 4, row.y + row.h / 2),
            Some(T::Row("StopTerminal(\"t9\")".into())),
            "× stops it"
        );
    }

    #[test]
    fn usage_bar_fits_every_agent() {
        use crate::usage::Limit;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let items = [
            UsageItem {
                name: "Claude",
                icon: crate::icons::find("claude"),
                five_hour: Some(Limit {
                    used: 24.0,
                    resets_at: Some(10_000),
                }),
                week: Some(Limit {
                    used: 95.0,
                    resets_at: Some(400_000),
                }),
                spent: None,
                note: "",
            },
            UsageItem {
                name: "Codex",
                icon: crate::icons::find("codex"),
                five_hour: None,
                week: None,
                spent: None,
                note: "no data yet",
            },
            UsageItem {
                name: "OpenCode",
                icon: crate::icons::find("opencode"),
                five_hour: None,
                week: None,
                spent: Some("today $0.42 · 1.2M tok".into()),
                note: "",
            },
        ];
        // Wide: everything; narrow: reset times and meters drop, both stay.
        for cells in [120, 46] {
            let (w, h) = (r.ui_w * cells, r.ui_h * 2);
            let mut buf = vec![0u32; w * h];
            let mut frame = Frame::pixels(&mut buf, w, h);
            let c = Colors::of(&theme());
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c,
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            usage_bar(
                &mut p,
                Rect { x: 0, y: 0, w, h },
                &items,
                true,
                true,
                0,
                T::None,
                &|i| (i == 1).then_some(T::Foot("connect")),
            );
            assert!(
                p.hits.iter().any(|h| h.1 == T::Foot("connect")),
                "the item's own click area"
            );
            // Codex's logo is blue: it is drawn.
            let blue = buf
                .iter()
                .any(|px| (px & 0xff) > 0xc0 && (px >> 16) & 0xff < 0x90);
            assert!(blue, "codex shown at {cells} cells");
            // 95 % is drawn in the alert color.
            assert!(buf.contains(&c.alert), "alert at {cells} cells");
            if cells == 120 {
                snapshot("usage_bar", &buf, w, h);
            }
        }
    }

    fn painter_test(
        cells_w: usize,
        cells_h: usize,
        f: impl FnOnce(&mut Painter<T>, Rect),
    ) -> (Vec<u32>, usize, usize) {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * cells_w, r.ui_h * cells_h);
        let mut buf = vec![0u32; w * h];
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme()),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        f(&mut p, Rect { x: 0, y: 0, w, h });
        (buf, w, h)
    }

    #[test]
    fn popup_rows_logos_and_hits() {
        use crate::engine::action::Action;
        use crate::popup::{Entry, Popup};
        let mut pi = Entry::item("Pi — not installed", Action::StartAgent("pi".into()));
        pi.enabled = false;
        pi.icon = crate::icons::find("pi");
        let pop = Popup::new(
            vec![
                Entry::item("Terminal", Action::NewTab),
                Entry::separator(),
                Entry::heading("Start an agent"),
                Entry {
                    icon: crate::icons::find("codex"),
                    ..Entry::item("Codex", Action::StartAgent("codex".into()))
                },
                pi,
                Entry::heading("Saved spaces"),
                Entry {
                    detail: "~/web".into(),
                    remove: Some(Action::DeleteSpacePreset("web".into())),
                    ..Entry::item("web", Action::OpenSpace("web".into()))
                },
                Entry::hint("↵ open\u{2003} ⌫ delete"),
            ],
            (0, 0),
        );
        let mut hits = Vec::new();
        let (buf, w, h) = painter_test(60, 24, |p, area| {
            let anchor = (area.w - 10, 20);
            popup(
                p,
                area,
                &pop.entries,
                anchor,
                false,
                Some(6),
                &|i| T::Tab(i, false),
                &|i| T::Tab(i, true),
                &|i| T::Row(format!("edit{i}")),
                T::None,
                T::Foot("in"),
            );
            hits = std::mem::take(&mut p.hits);
        });
        assert_eq!(hits[0].1, T::None, "outside first (closes)");
        let rows: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(rows.contains(&&T::Tab(0, false)), "Terminal");
        assert!(rows.contains(&&T::Tab(3, false)), "Codex");
        assert!(
            !rows.contains(&&T::Tab(4, false)),
            "not installed: no click"
        );
        assert!(!rows.contains(&&T::Tab(2, false)), "heading: no click");
        assert!(rows.contains(&&T::Tab(6, false)), "saved space opens");
        assert!(rows.contains(&&T::Tab(6, true)), "highlighted: its × shows");
        let x = rows.iter().position(|r| **r == T::Tab(6, true));
        let row = rows.iter().position(|r| **r == T::Tab(6, false));
        assert!(x > row, "the × is on top of its row");
        assert!(!rows.contains(&&T::Tab(7, false)), "a hint: no click");
        let blue = buf
            .iter()
            .any(|px| (px & 0xff) > 0xc0 && (px >> 16) & 0xff < 0x90);
        assert!(blue, "codex logo drawn");
        snapshot("popup", &buf, w, h);
    }

    #[test]
    fn a_menu_cuts_the_detail_before_the_name() {
        use crate::engine::action::Action;
        use crate::popup::Entry;
        let name = "New Worktree From an Issue";
        let draw = |detail: &str| {
            let entries = [Entry {
                detail: detail.into(),
                keys: "\u{2325}\u{2318}B".into(),
                ..Entry::item(name, Action::NewTab)
            }];
            let mut part = Rect::default();
            let (px, w, _) = painter_test(80, 8, |p, area| {
                let row = |i| T::Tab(i, false);
                let at = (area.w - 10, 20);
                let (out, inside) = (T::None, T::None);
                popup(
                    p, area, &entries, at, false, None, &row, &row, &row, out, inside,
                );
                part = p.hits.iter().find(|h| h.1 == T::Tab(0, false)).unwrap().0;
                part.w = p.px() * 10 + p.label_w(name, Style::Body);
            });
            let rows = px.chunks(w).skip(part.y).take(part.h);
            rows.map(|r| r[part.x..][..part.w].to_vec())
                .collect::<Vec<_>>()
        };
        let whole = draw("");
        assert!(whole == draw("issue, pull request, branch"));
        assert!(whole == draw(&"a long command ".repeat(9)));
    }

    #[test]
    fn popup_width_ignores_long_details() {
        use crate::engine::action::Action;
        use crate::popup::Entry;
        let width = |detail: &str| {
            let entries = vec![
                Entry::item("Terminal", Action::NewTab),
                Entry {
                    detail: detail.into(),
                    ..Entry::item("Build", Action::NewTab)
                },
            ];
            let mut hits = Vec::new();
            painter_test(200, 24, |p, area| {
                popup(
                    p,
                    area,
                    &entries,
                    (area.w - 10, 20),
                    false,
                    None,
                    &|i| T::Tab(i, false),
                    &|i| T::Tab(i, true),
                    &|i| T::Row(format!("edit{i}")),
                    T::None,
                    T::Foot("in"),
                );
                hits = std::mem::take(&mut p.hits);
            });
            hits.iter().find(|h| h.1 == T::Foot("in")).unwrap().0.w
        };
        let short = width("~/web");
        let long = width(&"cargo build --release && scripts/bundle.sh && ".repeat(6));
        assert_eq!(short, long, "a long command must not widen the menu");
    }

    #[test]
    fn space_form_draws_fields_and_buttons() {
        use crate::spaceform::{Field, SpaceForm};
        let mut f = SpaceForm::new("/tmp", vec![("Claude Code".into(), "claude".into())])
            .with_recent(vec!["/tmp".into(), "~/giti/spidey".into()]);
        f.step(Field::Tabs, 1);
        f.step(Field::Agent, 1);
        f.step(Field::Layout, 1);
        let mut hits = Vec::new();
        let (buf, w, h) = painter_test(90, 36, |p, area| {
            space_form(
                p,
                area,
                &f,
                &|h| T::Row(format!("{h:?}")),
                T::None,
                T::Foot("in"),
            );
            hits = std::mem::take(&mut p.hits);
        });
        let names: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.1 {
                T::Row(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        for want in [
            "Focus(Create)",
            "Focus(Cancel)",
            "Focus(Empty)",
            "Choose",
            "Step(Agent, 1)",
            "Focus(Every)",
        ] {
            assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
        }
        snapshot("space_form", &buf, w, h);
        f.worktree = true;
        f.branch.query = "feat/example".into();
        f.branch.cursor = f.branch.query.len();
        f.start.query = "origin/main".into();
        let (buf, w, h) = painter_test(90, 36, |p, area| {
            space_form(
                p,
                area,
                &f,
                &|h| T::Row(format!("{h:?}")),
                T::None,
                T::Foot("in"),
            );
        });
        snapshot("new_worktree", &buf, w, h);
        // Several repositories: more than one line has room for.
        f.repos = [
            "api",
            "packages/web",
            "infra",
            "mobile",
            "tools/release",
            "docs",
        ]
        .map(|r| (r.into(), r != "infra"))
        .to_vec();
        f.focus = Field::Repos;
        for (at, first) in [(0, "Repo(0)"), (5, "Repo(2)")] {
            f.repo_at = at;
            let mut hits = Vec::new();
            let (buf, w, h) = painter_test(90, 30, |p, area| {
                let hit = |h| T::Row(format!("{h:?}"));
                space_form(p, area, &f, &hit, T::None, T::Foot("in"));
                hits = std::mem::take(&mut p.hits);
            });
            let chips: Vec<_> = hits
                .iter()
                .filter(|(_, t)| matches!(t, T::Row(s) if s.starts_with("Repo(")))
                .collect();
            assert_eq!(chips[0].1, T::Row(first.into()));
            assert!(chips.iter().any(|c| c.1 == T::Row(format!("Repo({at})"))));
            for two in chips.windows(2) {
                assert!(two[0].0.x + two[0].0.w <= two[1].0.x, "{two:?}");
            }
            snapshot(&format!("new_task_{at}"), &buf, w, h);
        }
        let work = crate::pr::source::Work {
            label: "Issue #12  Fold the sidebar when a window gets narrow, please".into(),
            name: "#12 Fold the sidebar when a window gets".into(),
            branch: "12-fold-the-sidebar-when-a-window-gets".into(),
            start: "origin/main".into(),
            issue: Some(12),
            pull: None,
        };
        let f = SpaceForm::new("/tmp", vec![("Claude Code".into(), "claude".into())])
            .for_work("/tmp", work);
        for (cols, name) in [(90, "work_on_an_issue"), (36, "work_on_an_issue_narrow")] {
            let mut hits = Vec::new();
            let (buf, w, h) = painter_test(cols, 30, |p, area| {
                space_form(
                    p,
                    area,
                    &f,
                    &|h| T::Row(format!("{h:?}")),
                    T::None,
                    T::Foot("in"),
                );
                hits = std::mem::take(&mut p.hits);
            });
            let bottom = hits.iter().map(|(r, _)| r.y + r.h).max().unwrap();
            assert!(bottom <= h, "{name}: {bottom} of {h}");
            snapshot(name, &buf, w, h);
        }
    }

    #[test]
    fn find_bar_sits_at_the_top_right_with_its_buttons() {
        let mut hits = Vec::new();
        let mut bar = Rect::default();
        let (buf, w, h) = painter_test(70, 8, |p, area| {
            let view = FindView {
                query: "error",
                cursor: 5,
                pos: 3,
                total: 12,
                focused: true,
            };
            bar = find_bar(p, area, &view, &|h| T::Row(format!("{h:?}")));
            hits = std::mem::take(&mut p.hits);
        });
        let names: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.1 {
                T::Row(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        for want in ["Field", "Older", "Newer", "Close"] {
            assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
        }
        assert!(
            bar.x + bar.w < w && bar.x > w / 4,
            "at the right: {bar:?} in {w}"
        );
        assert!(bar.y < h / 2, "at the top");
        snapshot("find_bar", &buf, w, h);
    }

    #[test]
    fn a_browser_panes_toolbar_field_and_notes() {
        let typed = |text: &str| {
            let mut f = crate::palette::Palette::new();
            f.insert(text);
            f
        };
        let address = typed("localhost:5173/settings");
        let words = typed("make this button bigger");
        for (name, cells) in [("browser_bar", 100), ("browser_bar_narrow", 40)] {
            let mut hits = Vec::new();
            let (buf, w, h) = painter_test(cells, 18, |p, area| {
                let ch = p.ch();
                let line = |i: usize| Rect {
                    y: area.y + i * ch * 2,
                    h: ch * 2,
                    ..area
                };
                let mut bar = WebBar {
                    url: "http://localhost:5173/",
                    loading: false,
                    back: true,
                    forward: false,
                    notes: 2,
                    annotating: true,
                    list: false,
                    address: None,
                };
                let note = WebRow::Note {
                    label: "button \u{201c}Save\u{201d}",
                    field: &words,
                };
                browser_bar(p, line(0), &bar, line(1), Some(&note), &|h| {
                    T::Row(format!("{h:?}"))
                });
                bar.address = Some((&address, true));
                bar.loading = true;
                let notice = WebRow::Notice {
                    text: "This is a download: nothing is saved here",
                    open: true,
                };
                browser_bar(p, line(2), &bar, line(3), Some(&notice), &|h| {
                    T::Row(format!("{h:?}"))
                });
                let rest = Rect {
                    y: line(4).y,
                    h: area.h - line(4).y,
                    ..area
                };
                let notes = [(1, "button".to_string(), "bigger"), (2, "h1".into(), "red")];
                browser_notes(p, rest, &notes, &|h| T::Row(format!("{h:?}")));
                hits = std::mem::take(&mut p.hits);
            });
            snapshot(name, &buf, w, h);
            let has = |want: &str| hits.iter().any(|h| h.1 == T::Row(want.into()));
            for want in ["Back", "Forward", "Reload", "Stop", "Address", "Annotate"] {
                assert!(has(want), "{name}: {want}");
            }
            for want in ["NoteSave", "NoteCancel", "NoticeClose", "NoticeOpen"] {
                assert!(has(want), "{name}: {want}");
            }
            for want in ["Edit(1)", "Delete(2)", "Clear"] {
                assert!(has(want), "{name}: {want}");
            }
            assert!(
                hits.iter().all(|(r, _)| r.x + r.w <= w && r.y + r.h <= h),
                "{name}: inside the pane"
            );
            // Icons where the words don't fit: nothing goes missing.
            for want in ["Send", "Outside", "Notes"] {
                assert!(has(want), "{name}: {want}");
            }
        }
    }

    #[test]
    fn long_text_wraps_and_keeps_every_character() {
        let text = "cp -r target/release/Ringmaster.app /Applications/ && ul app ringmaster --open";
        let mut lines = Vec::new();
        let mut room = 0;
        painter_test(40, 4, |p, _| {
            room = p.cw() * 20;
            lines = wrap_text(p, text, room)
                .into_iter()
                .map(|(s, e)| (s, e, p.text_w(&text[s..e], false)))
                .collect();
        });
        assert!(lines.len() > 2, "{lines:?}");
        // The pieces join back into the text, in order, none too wide.
        let joined: String = lines.iter().map(|(s, e, _)| &text[*s..*e]).collect();
        assert_eq!(joined, text);
        assert!(lines.iter().all(|(_, _, w)| *w <= room), "{lines:?}");
        // Breaks come after spaces where a line has one.
        assert!(
            text[..lines[0].1].ends_with(' '),
            "{:?}",
            &text[..lines[0].1]
        );
        painter_test(10, 2, |p, _| assert_eq!(wrap_text(p, "", 100), [(0, 0)]));
    }

    #[test]
    fn command_form_wraps_a_long_command() {
        use crate::quickcmd::{CommandForm, Field};
        let mut f = CommandForm::new();
        f.focus = Field::Command;
        f.name.insert("Install");
        f.command.insert(
            "cp -r target/release/Ringmaster.app /Applications/ && ul app ringmaster && echo installed into the Applications folder",
        );
        let (buf, w, h) = painter_test(90, 40, |p, area| {
            command_form(p, area, &f, None, &|_| T::None, T::None, T::None);
        });
        snapshot("command_form_long", &buf, w, h);
    }

    #[test]
    fn command_form_draws_fields_and_buttons() {
        use crate::quickcmd::{CommandForm, QuickCommand};
        let hits_of = |f: &CommandForm, problem: Option<&str>| {
            let mut hits = Vec::new();
            let (buf, w, h) = painter_test(90, 36, |p, area| {
                command_form(
                    p,
                    area,
                    f,
                    problem,
                    &|h| T::Row(format!("{h:?}")),
                    T::None,
                    T::Foot("in"),
                );
                hits = std::mem::take(&mut p.hits);
            });
            let names: Vec<String> = hits
                .iter()
                .filter_map(|h| match &h.1 {
                    T::Row(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            (names, buf, w, h)
        };
        // A new one: no Delete, no × on an empty hotkey.
        let (names, ..) = hits_of(&CommandForm::new(), Some("Give it a name"));
        for want in [
            "Focus(Save)",
            "Focus(Cancel)",
            "Focus(Key)",
            "Choose",
            "Step(Open, 1)",
        ] {
            assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
        }
        assert!(
            !names
                .iter()
                .any(|n| n == "Focus(Delete)" || n == "ClearKey")
        );
        // Editing one with a hotkey: Delete and the hotkey's ×.
        let f = CommandForm::edit(&QuickCommand {
            name: "Tests".into(),
            command: "cargo test".into(),
            key: "super+shift+t".into(),
            dir: "~/giti".into(),
            open: crate::quickcmd::Open::Split,
        });
        let (names, buf, w, h) = hits_of(&f, None);
        assert!(names.iter().any(|n| n == "Focus(Delete)"), "{names:?}");
        assert!(names.iter().any(|n| n == "ClearKey"), "{names:?}");
        snapshot("command_form", &buf, w, h);
    }

    #[test]
    fn notice_draws_items_and_buttons() {
        let n = crate::notice::welcome();
        let mut hits = Vec::new();
        let (buf, w, h) = painter_test(100, 44, |p, area| {
            notice(
                p,
                area,
                &n,
                &|i| T::Row(format!("button {i}")),
                T::None,
                T::Foot("in"),
            );
            hits = std::mem::take(&mut p.hits);
        });
        let buttons: Vec<String> = hits
            .iter()
            .filter_map(|h| match &h.1 {
                T::Row(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(buttons, ["button 0", "button 1"]);
        snapshot("notice", &buf, w, h);
    }

    #[test]
    fn the_status_can_be_a_button() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 100, r.ui_h * 2);
        let theme = theme();
        let mut row = |hover, status: Option<T>| {
            let mut buf = vec![0u32; w * h];
            let mut frame = Frame::pixels(&mut buf, w, h);
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c: Colors::of(&theme),
                hover,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            let area = Rect { x: 0, y: 0, w, h };
            let right = ["CPU 12 %  1.4 GB".to_string(), "12:30".to_string()];
            let tab = |i, c| T::Tab(i, c);
            tab_bar(
                &mut p,
                area,
                &[],
                &right,
                &tab,
                T::New,
                T::None,
                &[],
                status,
            );
            let hits = std::mem::take(&mut p.hits);
            let hit = hits.into_iter().find(|h| h.1 == T::Foot("status"));
            (hit.map(|h| h.0), buf)
        };
        let (none, _) = row(None, None);
        assert_eq!(none, None);
        let (hit, plain) = row(None, Some(T::Foot("status")));
        let r = hit.expect("a button");
        assert!(r.x > w / 2 && r.x + r.w <= w && r.h <= h);
        let middle = Some(((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64));
        let (_, lit) = row(middle, Some(T::Foot("status")));
        let corner = (r.y + r.h / 2) * w + r.x + r.h / 4;
        assert_ne!(plain[corner], lit[corner], "lit under the mouse");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_tab_with_one_of_ringmasters_screens_shows_its_symbol() {
        let draw = |symbol| {
            let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
            let (w, h) = (r.ui_w * 70, r.ui_h * 2);
            let mut buf = vec![0u32; w * h];
            let mut frame = Frame::pixels(&mut buf, w, h);
            let chip = |title, symbol, current| TabChip {
                title,
                agent: None,
                icon: None,
                symbol,
                current,
                shift: 0,
                lifted: false,
            };
            let tabs = [
                chip("Schedules", symbol, true),
                chip("Resources", crate::tools::symbol("ring top"), false),
                chip("zsh", None, false),
            ];
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c: Colors::of(&theme()),
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            let area = Rect { x: 0, y: 0, w, h };
            let hit = |i, c| T::Tab(i, c);
            tab_bar(&mut p, area, &tabs, &[], &hit, T::New, T::None, &[], None);
            (buf, w, h)
        };
        let (with, w, h) = draw(crate::tools::symbol("ring schedules"));
        assert!(with != draw(None).0);
        snapshot("tab-bar-tools", &with, w, h);
    }

    #[test]
    fn tab_bar_hits_and_alert_tint() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 80, r.ui_h * 2);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let tabs = [
            TabChip {
                title: "zsh",
                agent: None,
                icon: None,
                symbol: None,
                current: true,
                shift: 0,
                lifted: false,
            },
            TabChip {
                title: "claude",
                agent: Some(("●", Tone::Alert)),
                icon: crate::icons::find("claude"),
                symbol: None,
                current: false,
                shift: 0,
                lifted: false,
            },
        ];
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect { x: 0, y: 0, w, h };
        let right = vec!["12:30".to_string(), "mac".to_string()];
        tab_bar(
            &mut p,
            area,
            &tabs,
            &right,
            &|i, c| T::Tab(i, c),
            T::New,
            T::None,
            &[("Files", true, T::Foot("files"))],
            None,
        );
        let hits = std::mem::take(&mut p.hits);
        let kinds: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(kinds.contains(&&T::Foot("files")), "toggle button");
        assert!(
            kinds.contains(&&T::Tab(0, true)),
            "close on the current tab"
        );
        assert!(
            !kinds.contains(&&T::Tab(1, true)),
            "no close on others unless hovered"
        );
        assert!(kinds.contains(&&T::New));
        assert!(kinds.contains(&&T::Foot("files")), "toggle button");
        let tab1 = hits.iter().find(|h| h.1 == T::Tab(1, false)).unwrap().0;
        // Inside the tab's capsule, right of its text.
        let px = buf[(tab1.y + tab1.h / 2) * w + tab1.x + tab1.w - tab1.h / 3];
        assert!(
            (px >> 16) & 0xff > ((px >> 8) & 0xff) + 10,
            "blocked tab is red: {px:06x}"
        );
        snapshot("tab_bar", &buf, w, h);
    }

    #[test]
    fn pane_menu_drops_before_other_buttons() {
        painter_test(48, 4, |p, area| {
            let buttons = ["…", "◧", "⬒", "▲", "□", "×"].map(|label| (label, T::Foot(label)));
            let h = p.ch() * 3 / 2;
            let step = (h - 6 * p.px()).max(p.ch()) + 2 * p.px();
            let full = 8 * p.cw() + 4 * p.px() + buttons.len() * step;
            for (w, count) in [(full, 6), (full - 1, 5)] {
                p.hits.clear();
                pane_header(
                    p,
                    Rect { w, h, ..area },
                    "shell",
                    "",
                    None,
                    None,
                    true,
                    &buttons,
                    T::None,
                );
                let hits = &p.hits[1..]; // The whole header also focuses the pane.
                assert_eq!(hits.len(), count);
                assert_eq!(hits.last().unwrap().1, buttons[buttons.len() - count].1);
                assert!(
                    hits.windows(2)
                        .all(|pair| pair[1].0.x + pair[1].0.w <= pair[0].0.x)
                );
            }
        });
    }

    #[test]
    fn panel_buttons_have_separate_hits_above_list() {
        for cells in [20, 40] {
            painter_test(cells, 12, |p, area| {
                let actions = ["review", "commit", "draft", "pull", "push"].map(T::Foot);
                let list = changes_toolbar(p, area, actions.clone());
                assert_eq!(p.hits.len(), actions.len());
                for ((r, hit), expected) in p.hits.iter().zip(actions) {
                    assert_eq!(*hit, expected);
                    assert!(r.y + r.h <= list.y && r.x + r.w <= area.w);
                }
                assert!(
                    p.hits
                        .windows(2)
                        .all(|pair| pair[0].0.x + pair[0].0.w <= pair[1].0.x)
                );
                p.hits.clear();
                let list = files_toolbar(p, area, "src", &|a| T::Row(format!("{a:?}")));
                for label in ["FindProject", "NewFile", "NewFolder"] {
                    assert!(p.hits.iter().any(|(_, hit)| *hit == T::Row(label.into())));
                }
                assert!(
                    p.hits
                        .iter()
                        .all(|(r, _)| r.y + r.h <= list.y && r.x + r.w <= area.w)
                );
                assert!(p.hits.windows(2).all(|pair| {
                    let (a, b) = (pair[0].0, pair[1].0);
                    a.x + a.w <= b.x || a.y + a.h <= b.y
                }));
            });
        }
    }

    #[test]
    fn the_pull_request_sits_between_the_buttons_and_the_list() {
        let row = |cells, text: &str, word: &str| {
            painter_test(cells, 10, |p, area| {
                let actions = ["review", "commit", "draft", "pull", "push"].map(T::Foot);
                let list = changes_toolbar(p, area, actions);
                p.hits.clear();
                let color = p.c.tint;
                let rest = panel_row(p, list, PULL_SYMBOL, text, word, color, Some(T::New));
                let (r, hit) = &p.hits[0];
                assert_eq!((hit, p.hits.len()), (&T::New, 1));
                assert_eq!((r.y, r.w, rest.y), (list.y, area.w, r.y + r.h));
                assert_eq!(rest.y + rest.h, area.y + area.h);
                // No room for a list below it: no row.
                p.hits.clear();
                let low = Rect {
                    h: r_low(p),
                    ..list
                };
                let same = panel_row(p, low, PULL_SYMBOL, text, word, color, Some(T::New));
                assert_eq!(same, low);
                assert!(p.hits.is_empty());
            })
        };
        fn r_low<H: Clone>(p: &Painter<H>) -> usize {
            p.ch() * 2
        }
        let (buf, w, h) = row(40, "#12  Fold the sidebar like a drawer", "1 failed");
        snapshot("pull_request_row", &buf, w, h);
        row(12, "#12  Fold the sidebar like a drawer", "changes asked");
        row(40, "Create Pull Request…", "");
    }

    #[test]
    fn header_and_toasts() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 70, r.ui_h * 12);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let ch = p.ch();
        let head = Rect {
            x: 0,
            y: 0,
            w,
            h: ch + ch / 2,
        };
        pane_header(
            &mut p,
            head,
            "claude",
            "~/ring",
            Some(("●", Tone::Alert, "needs you")),
            crate::icons::find("claude"),
            true,
            &[("◫", T::Foot("right")), ("×", T::Foot("close"))],
            T::None,
        );
        let area = Rect {
            x: 0,
            y: head.h,
            w,
            h: h - head.h,
        };
        // The mouse over the toast: its × shows (only then, like
        // Notification Center).
        p.hover = Some(((w - p.cw() * 4) as f64, (head.h + p.ch() * 2) as f64));
        toasts(
            &mut p,
            area,
            &[Toast {
                title: "claude needs you",
                body: "api · zsh",
                tone: Tone::Alert,
                icon: crate::icons::find("claude"),
                allow: true,
                button: None,
            }],
            &[],
            &|i, part| match part {
                ToastPart::Allow => T::Foot("allow"),
                ToastPart::Deny => T::Foot("deny"),
                part => T::Tab(i, part == ToastPart::Close),
            },
        );
        let hits = std::mem::take(&mut p.hits);
        let kinds: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(kinds.contains(&&T::Foot("close")));
        assert!(kinds.contains(&&T::Tab(0, false)) && kinds.contains(&&T::Tab(0, true)));
        // The Allow button is on top of the toast (a later hit), inside it.
        let toast = hits.iter().find(|h| h.1 == T::Tab(0, false)).unwrap().0;
        let allow = hits.iter().position(|h| h.1 == T::Foot("allow")).unwrap();
        let b = hits[allow].0;
        assert!(allow > hits.iter().position(|h| h.1 == T::Tab(0, false)).unwrap());
        assert!(b.x > toast.x && b.x + b.w <= toast.x + toast.w);
        // The header's close button is at the right end (a small margin).
        let close = hits.iter().find(|h| h.1 == T::Foot("close")).unwrap().0;
        assert!(close.x + close.w <= w && close.x + close.w + p.px() * 8 >= w);
        snapshot("header_toast", &buf, w, h);
    }

    #[test]
    fn a_toast_can_have_a_button_of_its_own() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 60, r.ui_h * 12);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let toast = |title, body| Toast {
            title,
            body,
            tone: Tone::Done,
            icon: None,
            allow: false,
            button: Some("Show"),
        };
        toasts(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &[
                toast("3 worktrees can go", "Merged or pushed, long untouched"),
                toast(
                    "Worktree removed: haos/fix-login",
                    "git branch haos/fix-login 0a1b2c3d4 brings its branch back",
                ),
            ],
            &[],
            &|i, part| T::Tab(i, part == ToastPart::Open),
        );
        // The toast itself, and the button on it.
        let hits = p.hits.iter().filter(|h| h.1 == T::Tab(0, true));
        let hits: Vec<Rect> = hits.map(|h| h.0).collect();
        assert_eq!(hits.len(), 2);
        assert!(hits[1].w < hits[0].w / 3 && hits[1].x > hits[0].x + hits[0].w / 2);
        snapshot("toast_button", &buf, w, h);
    }

    /// A short title leaves its room to the text at the right.
    #[test]
    fn palette_details_use_the_room_there_is() {
        let ink = |title: &str, detail: &str| {
            let rows = [PaletteRow {
                title: title.into(),
                detail: detail.into(),
                ..Default::default()
            }];
            let (px, w, h) = painter_test(100, 14, |p, area| {
                let mode = PaletteMode::Sources;
                let (hit, none) = (|_| T::None, T::None);
                palette(p, area, "", 0, None, &rows, 0, mode, &hit, none, T::New);
            });
            snapshot("palette_details", &px, w, h);
            px
        };
        let long = "branch, checked out · 3148 d ago · The octocat";
        assert!(ink("test", long) != ink("test", long.trim_end_matches("ctocat")));
        // A long title keeps two thirds.
        let title = "a branch with a name that takes more than its two thirds of the row";
        assert!(ink(title, long) == ink(title, &format!("{long} and more")));
    }

    /// Headings are no rows: they take no click, and the chosen row is
    /// always in view.
    #[test]
    fn palette_groups_have_headings() {
        let rows: Vec<PaletteRow> = (0..24)
            .map(|i| PaletteRow {
                head: (i % 8 == 0).then(|| format!("Group {}", i / 8)),
                title: format!("Row {i}"),
                ..Default::default()
            })
            .collect();
        for selected in [0, 7, 8, 23] {
            let mut shown = Vec::new();
            let (buf, w, h) = painter_test(80, 30, |p, area| {
                let mode = PaletteMode::Anything;
                let (hit, none) = (|i| T::Tab(i, false), T::None);
                palette(
                    p,
                    area,
                    "",
                    0,
                    None,
                    &rows,
                    selected,
                    mode,
                    &hit,
                    none,
                    T::New,
                );
                shown = p
                    .hits
                    .iter()
                    .filter_map(|h| match h.1 {
                        T::Tab(i, _) => Some((i, h.0.y)),
                        _ => None,
                    })
                    .collect();
            });
            assert!(
                shown.iter().any(|s| s.0 == selected),
                "{selected}: {shown:?}"
            );
            // 13 lines, with the headings among them.
            let heads = shown.iter().filter(|s| s.0 % 8 == 0).count();
            assert!((13 - 2..=13).contains(&(shown.len() + heads)), "{shown:?}");
            // A heading keeps its own line.
            for s in shown.windows(2) {
                let step = s[1].1 - s[0].1;
                let one = shown[1].1 - shown[0].1;
                let lines = if s[1].0 % 8 == 0 { 2 } else { 1 };
                assert_eq!(step, one * lines, "{shown:?}");
            }
            if selected == 8 {
                snapshot("palette_groups", &buf, w, h);
            }
        }
    }

    #[test]
    fn a_long_caption_stays_inside_the_palette() {
        let mut edge = 0;
        let mut draw = |caption: &str| {
            painter_test(60, 12, |p, area| {
                let mode = PaletteMode::Sources;
                let (hit, none) = (|_| T::None, T::None);
                palette(
                    p,
                    area,
                    "",
                    0,
                    Some(caption),
                    &[],
                    0,
                    mode,
                    &hit,
                    none,
                    T::New,
                );
                let shell = p.hits.iter().find(|h| h.1 == T::New).unwrap().0;
                edge = shell.x + shell.w;
            })
        };
        let (short, w, _) = draw("No.");
        let (long, ..) = draw(&"The answer was a long one. ".repeat(9));
        assert_ne!(short, long);
        for (a, b) in short.chunks(w).zip(long.chunks(w)) {
            assert_eq!(a[edge..], b[edge..]);
        }
    }

    #[test]
    fn palette_rows_are_clickable_and_scroll_to_selection() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 90, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let rows: Vec<PaletteRow> = (0..20)
            .map(|i| PaletteRow {
                title: format!("Command {i}"),
                detail: "cmd+k".into(),
                // One row with a logo.
                icon: (i == 16).then(|| crate::icons::find("codex")).flatten(),
                ..Default::default()
            })
            .collect();
        let area = Rect { x: 0, y: 0, w, h };
        palette(
            &mut p,
            area,
            "new ta",
            4,
            None,
            &rows,
            17,
            PaletteMode::Commands,
            &|i| T::Tab(i, false),
            T::None,
            T::New,
        );
        let hits = std::mem::take(&mut p.hits);
        assert_eq!(hits[0].1, T::None, "beside the box");
        assert_eq!(hits[1].1, T::New, "the box itself");
        let shown: Vec<usize> = hits
            .iter()
            .filter_map(|h| match h.1 {
                T::Tab(i, _) => Some(i),
                _ => None,
            })
            .collect();
        assert_eq!(shown.len(), 10, "ten rows, like Spotlight");
        assert_eq!(*shown.last().unwrap(), 17, "the selection is in view");
        snapshot("palette", &buf, w, h);
        let (buf, w, h) = painter_test(80, 16, |p, area| {
            let row = |title: &str, detail: &str, agent| PaletteRow {
                title: title.into(),
                detail: detail.into(),
                icon: crate::icons::find(agent),
                ..Default::default()
            };
            let rows = vec![
                row("● 14:08  codex · needs you  Review edits", "web", "codex"),
                row("14:04  claude · done  Tests passed", "api", "claude"),
            ];
            palette(
                p,
                area,
                "",
                0,
                Some("Agent Activity"),
                &rows,
                0,
                PaletteMode::Places,
                &|i| T::Tab(i, false),
                T::None,
                T::New,
            );
            assert_eq!(
                p.hits
                    .iter()
                    .filter(|h| matches!(h.1, T::Tab(_, false)))
                    .count(),
                2
            );
        });
        snapshot("agent_activity", &buf, w, h);
    }

    #[test]
    fn settings_controls_step_values() {
        use crate::settings::Kind;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 100, r.ui_h * 36);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let b = Kind::Bool;
        let ch = Kind::Choice(vec!["ringmaster".into(), "ember".into()]);
        let n = Kind::Number {
            step: 1.0,
            min: 6.0,
            max: 48.0,
        };
        let rows = [
            SettingRow {
                title: "Sidebar",
                help: "Spaces and agents",
                value: "on",
                kind: &b,
            },
            SettingRow {
                title: "Theme",
                help: "Colors",
                value: "ringmaster",
                kind: &ch,
            },
            SettingRow {
                title: "Font size",
                help: "In points",
                value: "14",
                kind: &n,
            },
        ];
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &["Look", "Window"],
            0,
            &SetBody::Rows(&rows),
            1,
            &mut 0,
            &|s| match s {
                SetHit::Section(i) => T::Tab(i, true),
                SetHit::Row(i) => T::Tab(i, false),
                SetHit::Step(i, d) => T::Foot(match (i, d) {
                    (0, _) => "toggle",
                    (1, -1) => "prev",
                    (1, _) => "next",
                    (_, -1) => "minus",
                    _ => "plus",
                }),
                _ => T::None,
            },
            &[("Close", T::New)],
            T::None,
            T::None,
        );
        let kinds: Vec<T> = p.hits.iter().map(|h| h.1.clone()).collect();
        for want in ["toggle", "prev", "next", "minus", "plus"] {
            assert!(kinds.contains(&T::Foot(want)), "{want}");
        }
        assert!(kinds.contains(&T::Tab(1, true)), "second section");
        assert!(kinds.contains(&T::New), "Close button");
        snapshot("settings", &buf, w, h);
    }

    #[test]
    fn the_agents_section_has_a_button_for_extensions() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 120, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let footer = [
            ("Reset to Defaults…", T::Foot("reset")),
            ("Open Agents File", T::Foot("agents")),
            ("MCP, Skills, Plugins…", T::Foot("extensions")),
            ("Done", T::Foot("done")),
        ];
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &["General", "Agents"],
            1,
            &SetBody::Rows(&[]),
            0,
            &mut 0,
            &|_| T::None,
            &footer,
            T::None,
            T::None,
        );
        let need = p.label_w("MCP, Skills, Plugins…", Style::Body);
        let mut hits = p.hits.iter();
        let b = hits.find(|(_, t)| *t == T::Foot("extensions"));
        let b = b.expect("the button").0;
        assert!(b.w >= need, "its name is cut: {} < {need}", b.w);
        snapshot("settings_agents_footer", &buf, w, h);
    }

    #[test]
    fn the_worktrees_section_can_be_used_with_the_mouse() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 120, r.ui_h * 34);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let cfg = crate::config::Config::default();
        let all = crate::settings::sections(Vec::new(), Vec::new(), Vec::new());
        let at = all
            .iter()
            .position(|s| s.title == crate::settings::WORKTREES);
        let at = at.expect("the section");
        let values: Vec<String> = all[at]
            .items
            .iter()
            .map(|i| crate::settings::current(&cfg, i.key))
            .collect();
        let rows: Vec<SettingRow> = std::iter::zip(&all[at].items, &values)
            .map(|(i, value)| SettingRow {
                title: i.title,
                help: i.help,
                value,
                kind: &i.kind,
            })
            .collect();
        let titles: Vec<&str> = all.iter().map(|s| s.title).collect();
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &titles,
            at,
            &SetBody::Rows(&rows),
            0,
            &mut 0,
            &|s| match s {
                SetHit::Step(i, _) => T::Tab(i, true),
                _ => T::None,
            },
            &[("Clean Up Worktrees…", T::Foot("clean")), ("Done", T::New)],
            T::None,
            T::None,
        );
        for i in 0..rows.len() {
            assert!(p.hits.iter().any(|h| h.1 == T::Tab(i, true)), "row {i}");
        }
        assert!(p.hits.iter().any(|h| h.1 == T::Foot("clean")));
        snapshot("settings_worktrees", &buf, w, h);
    }

    #[test]
    fn settings_footer_buttons_stay_off_the_sidebar() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        // Narrow: the four buttons don't fit at their full width.
        let (w, h) = (r.ui_w * 64, r.ui_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let footer = [
            ("Reset to Defaults…", T::Foot("reset")),
            ("Keyboard Shortcuts", T::Foot("keys")),
            ("Open Config File", T::Foot("config")),
            ("Done", T::Foot("done")),
        ];
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &["General", "Appearance"],
            0,
            &SetBody::Rows(&[]),
            0,
            &mut 0,
            &|s| match s {
                SetHit::Section(i) => T::Tab(i, true),
                _ => T::None,
            },
            &footer,
            T::None,
            T::None,
        );
        let side_right = p
            .hits
            .iter()
            .filter(|(_, t)| matches!(t, T::Tab(_, true)))
            .map(|(r, _)| r.x + r.w)
            .max()
            .expect("sections");
        let buttons: Vec<&(Rect, T)> = p
            .hits
            .iter()
            .filter(|(_, t)| matches!(t, T::Foot(_)))
            .collect();
        assert_eq!(buttons.len(), 4);
        for (b, t) in buttons {
            assert!(
                b.x >= side_right,
                "{t:?} at {} reaches the sidebar ({side_right})",
                b.x
            );
        }
        snapshot("settings_narrow", &buf, w, h);
    }

    #[test]
    fn commands_section_lists_commands_with_edit_and_delete() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 110, r.ui_h * 36);
        let mut buf = vec![0u32; w * h];
        let mut frame = Frame::pixels(&mut buf, w, h);
        let theme = Theme::ringmaster();
        let list = [
            CommandCard {
                name: "Run tests",
                command: "cargo test --all-targets",
                keys: "⇧⌘T".into(),
                place: "New tab",
            },
            CommandCard {
                name: "Deploy",
                command: "./deploy.sh",
                keys: String::new(),
                place: "Background",
            },
        ];
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &["Look", "Commands"],
            1,
            &SetBody::Commands(&list),
            1,
            &mut 0,
            &|s| match s {
                SetHit::Command(i, CmdAct::Select) => T::Row(format!("row{i}")),
                SetHit::Command(i, CmdAct::Edit) => T::Row(format!("edit{i}")),
                SetHit::Command(i, CmdAct::Delete) => T::Row(format!("delete{i}")),
                SetHit::NewCommand => T::New,
                _ => T::None,
            },
            &[("Done", T::None)],
            T::None,
            T::None,
        );
        let hits: Vec<T> = p.hits.iter().map(|h| h.1.clone()).collect();
        for want in ["row0", "edit0", "delete0", "row1", "edit1", "delete1"] {
            assert!(hits.contains(&T::Row(want.into())), "{want}");
        }
        assert!(hits.contains(&T::New), "New Command…");
        // The pencil and trash sit right of the row's hit, so they win.
        let at = |t: &str| p.hits.iter().position(|h| h.1 == T::Row(t.into())).unwrap();
        assert!(at("edit0") > at("row0") && at("delete0") > at("row0"));
        snapshot("settings_commands", &buf, w, h);
    }

    #[test]
    fn theme_gallery_shows_cards_and_hits_them() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 110, r.ui_h * 36);
        let mut buf = vec![0u32; w * h];
        let mut frame = Frame::pixels(&mut buf, w, h);
        let theme = Theme::ringmaster();
        let names = crate::config::BUILTIN_THEMES;
        let themes: Vec<Theme> = names.iter().filter_map(|n| Theme::builtin(n)).collect();
        let cards: Vec<ThemeCard> = names
            .iter()
            .zip(&themes)
            .map(|(name, theme)| ThemeCard {
                name,
                theme,
                current: *name == "ringmaster",
            })
            .collect();
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        // The last card selected: the gallery scrolls to it.
        let last = cards.len() - 1;
        settings(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &["Look", "Themes"],
            1,
            &SetBody::Themes(&cards),
            last,
            &mut 0,
            &|s| match s {
                SetHit::Theme(i) => T::Tab(i, false),
                _ => T::None,
            },
            &[("Close", T::New)],
            T::None,
            T::None,
        );
        let shown: Vec<usize> = p
            .hits
            .iter()
            .filter_map(|h| match h.1 {
                T::Tab(i, false) => Some(i),
                _ => None,
            })
            .collect();
        assert!(shown.contains(&last), "the selected card is in view");
        assert!(!shown.contains(&0), "scrolled past the first row");
        assert!(shown.len() >= THEME_COLUMNS);
        snapshot("themes", &buf, w, h);
    }

    #[test]
    fn side_list_scrolls_and_hits_rows() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 34, r.ui_h * 10);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let names: Vec<String> = (0..30).map(|i| format!("file{i}.rs")).collect();
        let rows: Vec<ListRow> = names
            .iter()
            .map(|n| ListRow {
                mark: "M",
                mark_color: 0xffcc00,
                icon: Some("doc"),
                icon_color: 0xffffff,
                text: n,
                depth: 0,
                bold: false,
                word: None,
            })
            .collect();
        side_list(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            "CHANGES  30",
            "",
            CHANGES_SYMBOL,
            &rows,
            5,
            &|i| T::Tab(i, false),
            Some(T::Row("Git".into())),
            T::New,
            T::None,
        );
        let shown: Vec<usize> = p
            .hits
            .iter()
            .filter_map(|h| match h.1 {
                T::Tab(i, _) => Some(i),
                _ => None,
            })
            .collect();
        assert_eq!(shown.first(), Some(&5), "starts at the scroll row");
        assert!(shown.len() >= 5 && shown.len() < 10, "{shown:?}");
        assert!(p.hits.iter().any(|h| h.1 == T::New), "close button");
        assert!(p.hits.iter().any(|h| h.1 == T::Row("Git".into())));
        snapshot("side_list", &buf, w, h);
        let (buf, w, h) = painter_test(40, 22, |p, area| {
            let area = files_toolbar(p, area, "~/Projects/example/src", &|a| {
                T::Row(format!("{a:?}"))
            });
            side_list(
                p,
                area,
                "FILES",
                "Files focused · Esc returns to terminal",
                FILES_SYMBOL,
                &rows,
                0,
                &|i| T::Tab(i, false),
                None,
                T::New,
                T::None,
            );
        });
        snapshot("files_navigation", &buf, w, h);
        let status = crate::panels::parse_status(
            "M  src/main.rs\0MM src/panels.rs\0 A docs/example.md\0?? src/search.rs\0",
        );
        let (buf, w, h) = painter_test(38, 9, |p, area| {
            let changes: Vec<_> = status
                .iter()
                .map(|(mark, name)| ListRow {
                    mark,
                    mark_color: if mark.starts_with('M') {
                        0xf9ce75
                    } else {
                        0x81d69e
                    },
                    icon: Some("doc"),
                    icon_color: p.c.fg,
                    text: name,
                    depth: 0,
                    bold: false,
                    word: None,
                })
                .collect();
            side_list(
                p,
                area,
                "CHANGES  4",
                "",
                CHANGES_SYMBOL,
                &changes,
                0,
                &|i| T::Tab(i, false),
                Some(T::Row("Git".into())),
                T::New,
                T::None,
            );
            assert_eq!(
                p.hits
                    .iter()
                    .filter(|h| matches!(h.1, T::Tab(_, false)))
                    .count(),
                changes.len()
            );
        });
        snapshot("index_status", &buf, w, h);
    }

    #[test]
    fn narrow_sidebar_footer_keeps_buttons_inside() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        // 14 cells: both labels don't fit, so both show as symbols.
        let (w, h) = (r.ui_w * 14, r.ui_h * 10);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let footer = [
            ("Go To", T::Foot("goto")),
            ("Settings", T::Foot("settings")),
        ];
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        sidebar(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &[],
            &footer,
            &to_hit,
            T::None,
            &mut Scroll::default(),
        );
        let foot: Vec<&(Rect, T)> = p
            .hits
            .iter()
            .filter(|h| matches!(h.1, T::Foot(_)))
            .collect();
        assert_eq!(foot.len(), 2, "both, as symbols");
        assert_eq!(foot[0].1, T::Foot("goto"));
        assert_eq!(foot[1].1, T::Foot("settings"));
        assert!(
            foot.iter().all(|h| h.0.x + h.0.w <= w),
            "nothing past the edge"
        );
        // Settings sits in the right corner, Go To at the left.
        assert!(foot[0].0.x < r.ui_w, "Go To at the left");
        let last = foot[1].0;
        assert!(last.x + last.w >= w - r.ui_w * 2, "Settings at the right");
    }

    #[test]
    fn narrow_sidebar_footer_with_three_buttons() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let theme = theme();
        let footer = [
            ("Go To", T::Foot("goto")),
            ("Hide Sidebar", T::Foot("hide")),
            ("Settings", T::Foot("settings")),
        ];
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        // From the default width down to too narrow for all three.
        for cells in [26, 18, 14, 10, 6] {
            let (w, h) = (r.ui_w * cells, r.ui_h * 10);
            let mut buf = vec![0u32; w * h];
            let mut frame = Frame::pixels(&mut buf, w, h);
            let mut p = Painter {
                clip: None,
                r: &mut r,
                frame: &mut frame,
                c: Colors::of(&theme),
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            sidebar(
                &mut p,
                Rect { x: 0, y: 0, w, h },
                &[],
                &footer,
                &to_hit,
                T::None,
                &mut Scroll::default(),
            );
            let foot: Vec<Rect> = p
                .hits
                .iter()
                .filter(|h| matches!(h.1, T::Foot(_)))
                .map(|h| h.0)
                .collect();
            assert!(!foot.is_empty(), "{cells}: something fits");
            for (i, a) in foot.iter().enumerate() {
                assert!(a.x + a.w <= w, "{cells}: inside");
                for b in &foot[i + 1..] {
                    assert!(a.x + a.w <= b.x, "{cells}: no overlap");
                }
            }
            if cells >= 14 {
                assert_eq!(foot.len(), 3, "{cells}: all three as symbols");
                let kinds: Vec<&T> = p
                    .hits
                    .iter()
                    .filter(|h| matches!(h.1, T::Foot(_)))
                    .map(|h| &h.1)
                    .collect();
                assert_eq!(kinds[2], &T::Foot("settings"), "Settings last");
                let last = foot[2];
                assert!(last.x + last.w + p.r.ui_w * 2 >= w, "in the corner");
            }
        }
    }

    #[test]
    fn titles_and_names_are_bold_in_the_one_family() {
        use crate::uifont::Weight;
        for st in [
            Style::Title,
            Style::Large,
            Style::Heading,
            Style::NameStrong,
            Style::Badge,
        ] {
            assert_eq!(st.weight(), Weight::Bold, "{st:?}");
        }
        assert_eq!(Style::Name.weight(), Weight::Regular);
        assert_eq!(Style::Badge.scale(), Style::Heading.scale());
        for st in [Style::Body, Style::Caption, Style::Input] {
            assert_eq!(st.weight(), Weight::Regular, "{st:?}");
        }
        assert_eq!(Style::Emphasis.weight(), Weight::Bold);
    }

    #[test]
    fn wide_sidebar_footer_pins_the_rest_to_the_right() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 40, r.ui_h * 10);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let footer = [
            ("Go To", T::Foot("goto")),
            ("Hide Sidebar", T::Foot("hide")),
            ("Settings", T::Foot("settings")),
        ];
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        sidebar(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            &[],
            &footer,
            &to_hit,
            T::None,
            &mut Scroll::default(),
        );
        let at = |k: &'static str| {
            p.hits
                .iter()
                .find(|h| h.1 == T::Foot(k))
                .map(|h| h.0)
                .unwrap_or_else(|| panic!("{k} drawn"))
        };
        let (goto, hide, settings) = (at("goto"), at("hide"), at("settings"));
        assert!(goto.x < hide.x && hide.x < settings.x, "left to right");
        // Settings ends where the hide button's right neighbor starts:
        // packed against the right edge, not after Go To.
        assert_eq!(hide.x + hide.w, settings.x);
        assert!(settings.x + settings.w <= w);
        let cw = p.r.ui_w;
        assert!(settings.x + settings.w + cw * 2 >= w, "in the corner");
    }

    #[test]
    fn empty_screen_buttons() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.ui_w * 60, r.ui_h * 20);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        empty_screen(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            "No terminals open",
            OPEN_HERE,
            &[("New Terminal", T::New)],
        );
        let b = p.hits.iter().find(|h| h.1 == T::New).expect("button").0;
        let mid = b.x + b.w / 2;
        assert!(mid.abs_diff(w / 2) <= r.ui_w, "centered");
        snapshot("empty_screen", &buf, w, h);

        // A narrow pane between two bars: nothing gets over its edges.
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let area = Rect {
            x: w / 3,
            y: 0,
            w: w / 3,
            h,
        };
        let three = [
            ("New Terminal", T::New),
            ("Start Agent", T::Foot("agent")),
            ("Close Space", T::Foot("close")),
        ];
        empty_screen(&mut p, area, "No terminals", OPEN_HERE, &three);
        assert_eq!(p.hits.len(), 3);
        for (b, _) in &p.hits {
            assert!(b.x >= area.x && b.x + b.w <= area.x + area.w, "{b:?}");
            assert!(b.y + b.h <= h, "{b:?}");
        }
        assert!(p.hits[0].0.y + p.hits[0].0.h <= p.hits[1].0.y);
        snapshot("empty_screen_narrow", &buf, w, h);
    }
}
