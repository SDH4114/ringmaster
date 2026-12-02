//! Silk's own interface around the terminals, like herdr-app's: the
//! sidebar, the tab row, pane headers, toasts, buttons. Every part draws
//! into the frame and records what its clickable pieces do
//! (`Painter::hits`), so everything drawn also works with the mouse.

use crate::config::Theme;
use crate::engine::layout::Rect;
use crate::engine::render::{self, Frame, Renderer, mix};
use crate::engine::scene::Mask;
use crate::sidebar::{Click, Kind, Row, Tone};
use crate::uifont;
use std::rc::Rc;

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
}

impl Colors {
    pub fn of(theme: &Theme) -> Colors {
        let chrome = mix(theme.background, theme.foreground, 0.05);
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
}

impl<H: Clone> Painter<'_, '_, H> {
    pub fn cw(&self) -> usize {
        self.r.cell_w
    }

    pub fn ch(&self) -> usize {
        self.r.cell_h
    }

    /// Thin line width (1 point).
    pub fn px(&self) -> usize {
        self.r.scale().round().max(1.0) as usize
    }

    fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.frame.width,
            h: self.frame.height,
        }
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
        let (px, rad) = (self.px(), self.radius() * 2);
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

    /// A macOS switch in `r` (a capsule track and a round knob), green
    /// when on.
    pub fn switch(&mut self, r: Rect, on: bool) {
        let c = self.c;
        let track = if on {
            c.done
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
        // On the terminal font's baseline, so rows keep their rhythm.
        let top = (y + self.r.baseline_px()) as isize - line.baseline as isize;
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
        if let Some(buf) = self.frame.buf_mut() {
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
        self.hits.push((r, h));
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
        self.text(x, y, s, color, true, n);
        r.x
    }
}

type Corners = Rc<[Rc<Mask>; 4]>;

thread_local! {
    static CORNERS: std::cell::RefCell<std::collections::HashMap<(usize, u8), Corners>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Antialiased quarter circles of radius `rad` (4×4 samples a pixel):
/// top-left, top-right, bottom-left, bottom-right; coverage × `alpha`.
fn corner_masks(rad: usize, alpha: u8) -> Corners {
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

/// The sidebar: spaces, agent cards, background terminals, and a footer
/// of buttons. `to_hit` turns a row's click into the caller's hit; `none`
/// marks the sidebar itself (clicks there do nothing, but stay there).
pub fn sidebar<W: Clone, P: Clone, H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    rows: &[Row<W, P>],
    footer: &[(&str, H)],
    to_hit: &dyn Fn(&Click<W, P>) -> H,
    none: H,
) {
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
    let bottom = (area.y + area.h).saturating_sub(foot_h);
    let mut y = area.y + ch / 2;
    for (i, row) in rows.iter().enumerate() {
        let h = match row.kind {
            Kind::Heading => ch + ch / 2,
            Kind::Agent => ch * 2 + ch / 2,
            _ => ch + ch / 3,
        };
        if row.kind == Kind::Heading && i > 0 {
            y += ch / 2;
        }
        if y + h > bottom {
            break;
        }
        let r = Rect {
            x: inner.x,
            y,
            w: inner.w,
            h,
        };
        let ty = y + (h.saturating_sub(ch)) / 2;
        match row.kind {
            Kind::Heading => {
                let used = p.text_in(inner, r.x + cw / 2, ty, &row.text, c.dim, true, cells);
                if !row.detail.is_empty() {
                    let color = if row.tone == Tone::Alert {
                        c.alert
                    } else {
                        c.dim
                    };
                    let x = r.x + cw / 2 + (used + 1) * cw;
                    p.text_in(
                        inner,
                        x,
                        ty,
                        &row.detail,
                        color,
                        true,
                        cells.saturating_sub(used + 1),
                    );
                }
                if let Some((label, click)) = &row.button {
                    if label == "+" {
                        let size = ch + ch / 4;
                        let bx = (r.x + r.w).saturating_sub(size);
                        let by = y + h.saturating_sub(size) / 2;
                        p.icon_button(bx, by, size, "plus", "+", c.dim, to_hit(click));
                    } else {
                        let bw = p.text_w(label, false) + 2 * cw;
                        let bx = (r.x + r.w).saturating_sub(bw);
                        p.button(bx, y, h, label, c.dim, to_hit(click));
                    }
                }
            }
            Kind::Agent => {
                let card = Rect {
                    y: y + ch / 8,
                    h: h - ch / 4,
                    ..r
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
                let logo = crate::icons::find(&row.text);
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
            Kind::Space | Kind::Tab | Kind::Background => {
                let current = row.tone == Tone::Current;
                let rad = p.radius();
                if current {
                    p.round(r, rad, c.selected);
                } else if row.click.is_some() && p.hovered(r) {
                    p.round(r, rad, c.hover);
                }
                let mut x = r.x + cw + row.indent * 2 * cw;
                if !row.mark.trim().is_empty() {
                    // The mark's own color (a current space keeps its red
                    // dot when an agent there needs you).
                    let color = match row.kind {
                        Kind::Background => c.dim,
                        _ if row.mark == "⇄" => c.dim,
                        _ => c.tone(crate::sidebar::mark_tone(&row.mark)),
                    };
                    let tone = if row.mark == "◌" {
                        Tone::Working
                    } else {
                        row.tone
                    };
                    let mark = mark_glyph(&row.mark, tone, p.tick);
                    p.text_in(inner, x, ty, &mark, color, true, 1);
                    x += 2 * cw;
                } else if row.kind == Kind::Tab {
                    x += 2 * cw;
                }
                // A row's own button (stop a background terminal) shows
                // under the mouse, in place of the detail. Its hit is
                // added below, after the row's own (on top of it).
                if let Some((label, _)) = &row.button
                    && p.hovered(r)
                {
                    let bw = (label.chars().count() + 2) * cw;
                    let bx = (r.x + r.w).saturating_sub(bw);
                    let room = bx.saturating_sub(x) / cw;
                    p.text_in(inner, x, ty, &row.text, c.fg, false, room);
                    let tc = if p.hovered(Rect { x: bx, w: bw, ..r }) {
                        c.fg
                    } else {
                        c.dim
                    };
                    p.text(bx + cw, ty, label, tc, false, label.chars().count());
                } else {
                    let left = (r.x + r.w - x) / cw;
                    let detail = row.detail.chars().count();
                    let (name_room, show_detail) = if detail > 0 && left > detail + 4 {
                        (left - detail - 2, true)
                    } else {
                        (left.saturating_sub(1), false)
                    };
                    let color = match row.kind {
                        Kind::Tab if !current => c.dim,
                        _ => c.fg,
                    };
                    p.text_in(inner, x, ty, &row.text, color, current, name_room);
                    if show_detail {
                        p.text_right(r.x + r.w - cw / 2, ty, &row.detail, c.dim, detail);
                    }
                }
            }
        }
        if let Some(click) = &row.click {
            p.hit(r, to_hit(click));
        }
        if let Some((label, click)) = &row.button
            && !(row.kind == Kind::Heading && label == "+")
        {
            // The button is on top of its row.
            let bw = (label.chars().count() + 2) * cw;
            let br = Rect {
                x: (r.x + r.w).saturating_sub(bw),
                w: bw,
                ..r
            };
            p.hit(br, to_hit(click));
        }
        y += h;
    }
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
        // Only buttons that fit whole: a narrow sidebar drops the last.
        let right = inner.x + inner.w;
        let mut x = inner.x;
        for (label, h) in footer {
            let w = (label.chars().count() + 2) * cw;
            if x + w > right {
                break;
            }
            let symbol = match *label {
                "Go To" => Some("magnifyingglass"),
                "Settings" => Some("gearshape"),
                _ => None,
            };
            let s = p.symbol_px();
            let lead = if symbol.is_some() { s + cw / 2 } else { 0 };
            let bw = p.text_w(label, false) + 2 * cw + lead;
            if x + bw > right {
                break;
            }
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
            p.text(x + cw + lead, r.y, label, tint, false, 20);
            p.hit(r, h.clone());
            x += r.w;
        }
    }
}

/// The screen of a window with nothing open: a line of text and buttons,
/// centered in `area`.
pub fn empty_screen<H: Clone>(
    p: &mut Painter<'_, '_, H>,
    area: Rect,
    text: &str,
    buttons: &[(&str, H)],
) {
    let (cw, ch) = (p.cw(), p.ch());
    let bg = p.c.bg;
    p.fill(area, bg);
    let cy = area.y + area.h / 2;
    let tw = p.text_w(text, false);
    let dim = p.c.dim;
    p.text(
        area.x + area.w.saturating_sub(tw) / 2,
        cy.saturating_sub(ch * 2),
        text,
        dim,
        false,
        text.chars().count(),
    );
    let total: usize = buttons
        .iter()
        .map(|(l, _)| (l.chars().count() + 2) * cw)
        .sum::<usize>()
        + buttons.len().saturating_sub(1) * cw;
    let mut x = area.x + area.w.saturating_sub(total) / 2;
    let fg = p.c.fg;
    let sel = p.c.selected;
    for (label, h) in buttons {
        let w = (label.chars().count() + 2) * cw;
        let b = Rect {
            x,
            y: cy,
            w,
            h: ch * 3 / 2,
        };
        p.round(b, b.h / 2, sel);
        p.button(x, cy, ch * 3 / 2, label, fg, h.clone());
        x += w + cw;
    }
}

/// One tab of the tab row.
pub struct TabChip<'a> {
    pub title: &'a str,
    /// The tab's most urgent agent: its mark and tone.
    pub agent: Option<(&'a str, Tone)>,
    /// The logo of what runs in it (an agent or a known program).
    pub icon: Option<&'static crate::icons::Icon>,
    pub current: bool,
}

/// One agent in the usage bar.
pub struct UsageItem<'a> {
    pub name: &'a str,
    pub icon: Option<&'static crate::icons::Icon>,
    pub five_hour: Option<crate::usage::Limit>,
    pub week: Option<crate::usage::Limit>,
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
    name + if item.five_hour.is_none() && item.week.is_none() {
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
    // Less detail until every agent fits: reset times go first, then the
    // meters.
    let cells = |bars: bool, resets: bool| -> usize {
        items
            .iter()
            .map(|i| item_cells(i, bars, resets, meter, now) + 1)
            .sum::<usize>()
            + 1
    };
    let room = r.w / cw.max(1);
    let (bars, resets) = [(bars, resets), (bars, false), (false, false)]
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
            let n = item.note.chars().count();
            p.text(x, ty, item.note, c.dim, false, n);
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
                p.fill(track, mix(c.chrome, c.fg, 0.12));
                let filled = (track.w as f64 * l.used / 100.0).round() as usize;
                if filled > 0 {
                    p.fill(
                        Rect {
                            w: filled.min(track.w),
                            ..track
                        },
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

/// A menu Silk draws (the "+" menu): hangs from `anchor` (its top right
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
    outside: H,
    inside: H,
) {
    use crate::popup::Kind;
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let item_h = ch + ch / 2;
    let head_h = ch + ch / 4;
    let sep_h = ch / 2;
    let height = |e: &crate::popup::Entry| match e.kind {
        Kind::Item => item_h,
        Kind::Heading | Kind::Hint => head_h,
        Kind::Separator => sep_h,
    };
    let any_icon = entries.iter().any(|e| e.icon.is_some());
    let cells = entries
        .iter()
        .map(|e| {
            let keys = e.keys.chars().count();
            let detail = e.detail.chars().count();
            usize::from(any_icon) * 3
                + e.label.chars().count()
                + if keys > 0 { keys + 4 } else { 0 }
                + if detail > 0 { detail + 3 } else { 0 }
                + if e.remove.is_some() { 3 } else { 0 }
        })
        .max()
        .unwrap_or(0)
        .max(22)
        + 4;
    let w = (cells * cw).min(area.w.saturating_sub(2 * cw));
    let h = entries.iter().map(height).sum::<usize>() + ch / 2;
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
    let mut ry = r.y + ch / 4;
    for (i, e) in entries.iter().enumerate() {
        let eh = height(e);
        let row = Rect {
            x: r.x + px * 3,
            y: ry,
            w: r.w.saturating_sub(px * 6),
            h: eh,
        };
        match e.kind {
            Kind::Separator => {
                p.fill(
                    Rect {
                        x: row.x + cw / 2,
                        y: ry + eh / 2,
                        w: row.w.saturating_sub(cw),
                        h: px,
                    },
                    mix(bg, c.fg, 0.14),
                );
            }
            Kind::Heading => {
                let ty = ry + eh.saturating_sub(ch);
                p.text(row.x + cw, ty, &e.label, c.dim, false, cells);
            }
            Kind::Hint => {
                let ty = ry + eh.saturating_sub(ch) / 2;
                let faint = mix(bg, c.dim, 0.75);
                p.text(row.x + cw, ty, &e.label, faint, false, cells);
            }
            Kind::Item => {
                let pickable = e.enabled && e.action.is_some();
                let lit = selected == Some(i) || p.hovered(row);
                if pickable && lit {
                    let rad = p.radius();
                    p.round(row, rad, c.selected);
                }
                let ty = ry + eh.saturating_sub(ch) / 2;
                let color = if pickable { c.fg } else { c.dim };
                let mut tx = row.x + cw;
                if let Some(icon) = e.icon {
                    let s = p.icon_px();
                    // Not installed: the logo is drawn fainter (dim tint
                    // for marks; colored ones still show, a bit lighter).
                    p.icon(tx, ry + eh.saturating_sub(s) / 2, s, icon, color);
                    if !pickable {
                        p.fill_alpha(
                            Rect {
                                x: tx,
                                y: ry + eh.saturating_sub(s) / 2,
                                w: s,
                                h: s,
                            },
                            bg,
                            150,
                        );
                    }
                }
                if any_icon {
                    tx += 3 * cw;
                }
                let keys = e.keys.chars().count();
                let detail = e.detail.chars().count();
                // Right edge for keys/detail: the × sits beyond it.
                let mut right = row.x + row.w - cw;
                let remove = e.remove.is_some() && pickable;
                if remove {
                    right = right.saturating_sub(3 * cw);
                }
                let label_room = cells.saturating_sub(
                    keys + 6 + if detail > 0 { detail + 3 } else { 0 } + 3 * usize::from(remove),
                );
                p.text(tx, ty, &e.label, color, false, label_room.max(4));
                if keys > 0 {
                    right = p
                        .text_right(right, ty, &e.keys, c.dim, keys)
                        .saturating_sub(2 * cw);
                }
                if detail > 0 {
                    p.text_right(right, ty, &e.detail, c.dim, detail);
                }
                if pickable {
                    p.hit(row, row_hit(i));
                }
                // The ×: faint on the lit row, red under the mouse; its
                // hit comes after the row's, so it wins there.
                if remove && lit {
                    let bx = Rect {
                        x: row.x + row.w - 3 * cw,
                        y: row.y + px * 2,
                        w: 3 * cw - px * 2,
                        h: eh.saturating_sub(px * 4),
                    };
                    let over = p.hovered(bx);
                    if over {
                        let rad = p.radius();
                        p.round(bx, rad, mix(c.selected, c.alert, 0.45));
                    }
                    let tint = if over { c.fg } else { c.dim };
                    p.text(bx.x + cw, ty, "×", tint, false, 1);
                    p.hit(bx, remove_hit(i));
                }
            }
        }
        ry += eh;
    }
}

/// What a click in the New Space window does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FormHit {
    Focus(crate::spaceform::Field),
    Step(crate::spaceform::Field, i32),
    /// The folder's "Choose…" button.
    Choose,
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
    let row_h = ch * 2;
    let rows: Vec<Field> = [
        Field::Name,
        Field::Folder,
        Field::Agent,
        Field::Layout,
        Field::Every,
        Field::Save,
    ]
    .into_iter()
    .filter(|r| f.shows(*r))
    .collect();
    let cells = 64.min(area.w / cw.max(1)).max(30);
    let w = cells * cw;
    let h = ch * 3 + rows.len() * row_h + ch * 2 + ch * 3 + ch;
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
    p.text(r.x + 2 * cw, r.y + ch, "New Space", c.fg, true, cells);
    let label_w = 16 * cw;
    let cx = r.x + 2 * cw + label_w;
    let cwide = r.w.saturating_sub(label_w + 4 * cw);
    let mut y = r.y + ch * 3;
    // A text field: its box, text and (focused) a cursor.
    let text_field = |p: &mut Painter<H>,
                      x: usize,
                      y: usize,
                      w: usize,
                      field: &crate::palette::Palette,
                      focused: bool,
                      hint: &str| {
        let bx = Rect {
            x,
            y: y + ch / 4,
            w,
            h: ch + ch / 2,
        };
        let edge = if focused {
            c.accent
        } else {
            mix(bg, c.fg, 0.2)
        };
        let t = if focused { px * 2 } else { px };
        let rad = p.radius();
        p.ring(bx, rad, t, edge, mix(c.bg, c.fg, 0.03));
        let ty = bx.y + (bx.h - ch) / 2;
        let room = w / cw - 2;
        let text = &field.query;
        let n = text.chars().count();
        // Long text shows its end.
        let skip = n.saturating_sub(room);
        let shown: String = text.chars().skip(skip).collect();
        if shown.is_empty() && !focused {
            p.text(bx.x + cw, ty, hint, c.dim, false, room);
        } else {
            p.text(bx.x + cw, ty, &shown, c.fg, false, room);
            if shown.is_empty() {
                p.text(bx.x + cw, ty, hint, mix(bg, c.dim, 0.6), false, room);
            }
        }
        if focused {
            let before: String = text[..field.cursor.min(text.len())]
                .chars()
                .skip(skip)
                .collect();
            let at = p.text_w(&before, false);
            p.fill(
                Rect {
                    x: bx.x + cw + at,
                    y: ty,
                    w: px * 2,
                    h: ch,
                },
                c.accent,
            );
        }
        bx
    };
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
                let b = p.button(
                    cx + cwide - bw,
                    y + ch / 4,
                    ch + ch / 2,
                    "Choose…",
                    c.fg,
                    hit(FormHit::Choose),
                );
                let _ = b;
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
            Field::Every => {
                let v = if f.every {
                    "every pane"
                } else {
                    "the first pane"
                };
                choice(p, y, *row, v, None, focused);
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
    let bh = ch + ch;
    let button = |p: &mut Painter<H>, x: usize, label: &str, field: Field, primary: bool| {
        let n = label.chars().count() + 4;
        let b = Rect {
            x,
            y,
            w: n * cw,
            h: bh,
        };
        let fill = if primary {
            c.accent
        } else {
            mix(bg, c.fg, 0.08)
        };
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
        let tc = if primary { c.bg } else { c.fg };
        p.text(b.x + 2 * cw, y + (bh - ch) / 2, label, tc, primary, n);
        p.hit(b, hit(FormHit::Focus(field)));
        b
    };
    button(p, r.x + 2 * cw, "Empty Space", Field::Empty, false);
    let create_w = ("Create".len() + 4) * cw;
    let cancel_w = ("Cancel".len() + 4) * cw;
    let right = r.x + r.w - 2 * cw;
    button(p, right - create_w, "Create", Field::Create, true);
    button(
        p,
        right - create_w - cw - cancel_w,
        "Cancel",
        Field::Cancel,
        false,
    );
    p.text(
        r.x + 2 * cw,
        y + bh + ch / 2,
        "Tab next\u{2003} ←→ change\u{2003} ↵ create\u{2003} esc cancel",
        c.dim,
        false,
        cells - 4,
    );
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
/// (status items) at the right end. `tab_hit(i, close)`.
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
    for (i, tab) in tabs.iter().enumerate() {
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
        }
        let room = tab_w.saturating_sub(col + 3);
        let color = if tab.current { c.fg } else { c.dim };
        p.text(x + col * cw, ty, tab.title, color, tab.current, room);
        p.hit(r, tab_hit(i, false));
        if tab.current || hovered {
            let size = chip.h.saturating_sub(inset * 2).max(ch);
            let cx = (chip.x + chip.w).saturating_sub(size + inset);
            let cy = chip.y + chip.h.saturating_sub(size) / 2;
            p.icon_button(cx, cy, size, "xmark", "×", c.dim, tab_hit(i, true));
        }
        x += r.w;
    }
    {
        let size = area.h.saturating_sub(px) * 3 / 4;
        let y = area.y + area.h.saturating_sub(size) / 2;
        p.icon_button(x + cw / 2, y, size, "plus", "+", c.dim, new);
        x += size + cw / 2;
    }
    // Toggle buttons at the right end (Changes, Files), then the status.
    let mut right_edge = area.x + area.w;
    let bh = area.h.saturating_sub(px);
    for (label, on, h) in buttons.iter().rev() {
        let bw = (label.chars().count() + 2) * cw;
        if right_edge < x + 4 * cw + bw {
            break;
        }
        right_edge -= bw;
        let r = Rect {
            x: right_edge,
            y: area.y,
            w: bw,
            h: bh,
        };
        if *on {
            let inset = (area.h / 7).max(px);
            let chip = Rect {
                x: r.x + inset,
                y: r.y + inset,
                w: r.w.saturating_sub(2 * inset),
                h: r.h.saturating_sub(2 * inset),
            };
            let rad = p.radius() + inset;
            p.round(chip, rad, c.selected);
        }
        p.button(
            right_edge,
            area.y,
            bh,
            label,
            if *on { c.fg } else { c.dim },
            h.clone(),
        );
    }
    if right_cells > 0 && x + 4 * cw + (right_cells + 1) * cw < right_edge {
        p.text_right(right_edge - cw, ty, &right_text, c.dim, right_cells);
    }
}

/// A row of a side list (Changes, Files).
pub struct ListRow<'a> {
    pub mark: &'a str,
    pub mark_color: u32,
    pub text: &'a str,
    pub depth: usize,
    pub bold: bool,
}

/// The right-hand panel: a title, an optional note (an error, "no
/// changes"), and rows from `scroll` on. `row_hit(i)` for row i.
#[allow(clippy::too_many_arguments)]
pub fn side_list<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    title: &str,
    note: &str,
    rows: &[ListRow],
    scroll: usize,
    row_hit: &dyn Fn(usize) -> H,
    close: H,
    none: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, none);
    p.fill(area, c.chrome);
    p.fill(Rect { w: px, ..area }, c.line);
    let head = ch + ch / 2;
    p.text(
        area.x + cw,
        area.y + ch / 4,
        title,
        c.dim,
        true,
        (area.w / cw).saturating_sub(5),
    );
    p.button(area.x + area.w - 3 * cw, area.y, head, "×", c.dim, close);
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
            p.fill(r, c.hover);
        }
        let x = area.x + cw + row.depth * 2 * cw;
        let mark_cells = row.mark.chars().count().max(1);
        p.text(x, y + ch / 8, row.mark, row.mark_color, true, mark_cells);
        let tx = x + (mark_cells + 1) * cw;
        let room = (area.x + area.w).saturating_sub(tx + cw) / cw;
        p.text(tx, y + ch / 8, row.text, c.fg, row.bold, room);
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
    p.hit(r, focus);
    let ty = r.y + r.h.saturating_sub(ch) / 2;
    // Buttons first (right to left) so we know the room left for text.
    let mut right = r.x + r.w;
    for (label, h) in buttons.iter().rev() {
        let bw = (label.chars().count() + 2) * cw;
        right = right.saturating_sub(bw);
        p.button(right, r.y, r.h.saturating_sub(px), label, c.dim, h.clone());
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
}

/// Toasts stacked at the top right of `area`, newest first.
/// `toast_hit(i, close)`.
pub fn toasts<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    items: &[Toast],
    toast_hit: &dyn Fn(usize, bool) -> H,
) {
    let c = p.c;
    let (cw, ch) = (p.cw(), p.ch());
    let w = (40 * cw).min(area.w.saturating_sub(2 * cw));
    let h = ch * 2 + ch;
    let mut y = area.y + ch / 2;
    for (i, t) in items.iter().enumerate() {
        if y + h > area.y + area.h {
            break;
        }
        let r = Rect {
            x: (area.x + area.w).saturating_sub(w + cw),
            y,
            w,
            h,
        };
        let color = c.tone(t.tone);
        let bg = if p.hovered(r) {
            mix(c.chrome, c.fg, 0.10)
        } else {
            mix(c.chrome, c.fg, 0.04)
        };
        p.panel(r, bg);
        p.hit(r, toast_hit(i, false));
        let (mark, _) = crate::sidebar::mark_for(match t.tone {
            Tone::Alert => "blocked",
            Tone::Done => "done",
            _ => "working",
        });
        let cells = w / cw;
        p.text(r.x + cw, r.y + ch / 2, mark, color, true, 1);
        let mut tx = r.x + 3 * cw;
        if let Some(icon) = t.icon {
            let s = p.icon_px();
            p.icon(tx, r.y + ch / 2 + ch.saturating_sub(s) / 2, s, icon, c.fg);
            tx += s + cw / 2 + cw / 4;
        }
        p.text(
            tx,
            r.y + ch / 2,
            t.title,
            c.fg,
            true,
            cells.saturating_sub(7 + (tx - r.x - 3 * cw) / cw),
        );
        p.text(
            r.x + 3 * cw,
            r.y + ch / 2 + ch,
            t.body,
            c.dim,
            false,
            cells.saturating_sub(5),
        );
        let close = Rect {
            x: r.x + r.w - 3 * cw,
            y: r.y,
            w: 3 * cw,
            h: ch + ch / 2,
        };
        if p.hovered(close) {
            let hc = mix(bg, c.fg, 0.12);
            p.fill(close, hc);
        }
        p.text(close.x + cw, r.y + ch / 4, "×", c.dim, false, 1);
        p.hit(close, toast_hit(i, true));
        y += h + ch / 2;
    }
}

/// The palette's box: a text field (with a cursor at byte `cursor`)
/// over a list of (title, keys or detail) rows. `label`: a question
/// shown instead of rows. Clicking a row: `row_hit(i)`; beside the box:
/// `outside`.
#[allow(clippy::too_many_arguments)]
pub fn palette<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    query: &str,
    cursor: usize,
    label: Option<&str>,
    rows: &[(String, String, Option<&'static crate::icons::Icon>)],
    selected: usize,
    row_hit: &dyn Fn(usize) -> H,
    outside: H,
    inside: H,
) {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, outside);
    let cells = (area.w / cw).saturating_sub(4).clamp(10, 72);
    let visible = rows.len().min(14);
    let row_h = ch + ch / 3;
    let field_h = ch * 2;
    let label_h = if label.is_some() { row_h } else { 0 };
    let box_w = cells * cw;
    let box_h = field_h + label_h + visible * row_h + if visible > 0 { ch / 2 } else { 0 };
    let r = Rect {
        x: area.x + area.w.saturating_sub(box_w) / 2,
        y: area.y + (area.h / 8).min(ch * 6),
        w: box_w,
        h: box_h,
    };
    let bg = mix(c.chrome, c.fg, 0.03);
    p.panel(r, bg);
    p.hit(r, inside);
    // The field: text scrolled so the cursor shows, and a bar cursor.
    let text_cells = cells.saturating_sub(4);
    let before = query[..cursor.min(query.len())].chars().count();
    let skip = before.saturating_sub(text_cells.saturating_sub(1));
    let shown: String = query.chars().skip(skip).take(text_cells).collect();
    let fy = r.y + (field_h - ch) / 2;
    p.text(r.x + cw, fy, "›", c.dim, true, 1);
    p.text(r.x + 3 * cw, fy, &shown, c.fg, false, text_cells);
    let typed: String = query[..cursor.min(query.len())]
        .chars()
        .skip(skip)
        .collect();
    let cx = r.x + 3 * cw + p.text_w(&typed, false);
    p.fill(
        Rect {
            x: cx,
            y: fy,
            w: px * 2,
            h: ch,
        },
        c.fg,
    );
    p.fill(
        Rect {
            x: r.x,
            y: r.y + field_h - px,
            w: r.w,
            h: px,
        },
        c.line,
    );
    let mut y = r.y + field_h;
    if let Some(label) = label {
        p.text(
            r.x + cw,
            y + (row_h - ch) / 2,
            label,
            c.dim,
            false,
            cells - 2,
        );
        y += row_h;
    }
    let first = selected.saturating_sub(visible.saturating_sub(1));
    for (i, (title, keys, icon)) in rows.iter().enumerate().skip(first).take(visible) {
        let row = Rect {
            x: r.x + px,
            y,
            w: r.w.saturating_sub(2 * px),
            h: row_h,
        };
        let row = Rect {
            x: row.x + px * 4,
            w: row.w.saturating_sub(px * 8),
            ..row
        };
        let rad = p.radius();
        if i == selected {
            p.round(row, rad, c.selected);
        } else if p.hovered(row) {
            p.round(row, rad, c.hover);
        }
        let ty = y + (row_h - ch) / 2;
        let key_cells = keys.chars().count().min(cells / 2);
        let mut tx = r.x + 2 * cw;
        if let Some(icon) = icon {
            let s = p.icon_px();
            p.icon(tx, y + row_h.saturating_sub(s) / 2, s, icon, c.fg);
            tx += 3 * cw;
        }
        let room = cells.saturating_sub(key_cells + 4 + (tx - r.x - 2 * cw) / cw);
        p.text(tx, ty, title, c.fg, i == selected, room);
        if key_cells > 0 {
            p.text_right(r.x + r.w - cw, ty, keys, c.dim, key_cells);
        }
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
}

/// The settings screen: sections on the left, options with their
/// controls (switch, ‹ choice ›, − number +) on the right, and buttons
/// at the bottom.
#[allow(clippy::too_many_arguments)]
pub fn settings<H: Clone>(
    p: &mut Painter<H>,
    area: Rect,
    sections: &[&str],
    section: usize,
    rows: &[SettingRow],
    selected: usize,
    hit: &dyn Fn(SetHit) -> H,
    footer: &[(&str, H)],
    outside: H,
    inside: H,
) {
    use crate::settings::Kind as K;
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    p.hit(area, outside);
    let w = (area.w * 9 / 10).min(cw * 96).max(cw * 40).min(area.w);
    let h = (area.h * 9 / 10).min(ch * 34).min(area.h);
    let r = Rect {
        x: area.x + area.w.saturating_sub(w) / 2,
        y: area.y + area.h.saturating_sub(h) / 2,
        w,
        h,
    };
    let bg = mix(c.chrome, c.fg, 0.02);
    p.panel(r, bg);
    p.hit(r, inside);
    // Title.
    p.text(r.x + 2 * cw, r.y + ch / 2, "Settings", c.fg, true, 20);
    let top = r.y + ch * 2;
    let foot_h = ch * 2;
    // Sections.
    let left_w = 18 * cw;
    p.fill(
        Rect {
            x: r.x + left_w,
            y: top,
            w: px,
            h: r.h.saturating_sub(top - r.y + foot_h),
        },
        c.line,
    );
    for (i, title) in sections.iter().enumerate() {
        let row = Rect {
            x: r.x + px,
            y: top + i * (ch + ch / 2),
            w: left_w - px,
            h: ch + ch / 2,
        };
        let row = Rect {
            x: row.x + px * 6,
            w: row.w.saturating_sub(px * 12),
            ..row
        };
        let rad = p.radius();
        if i == section {
            p.round(row, rad, c.selected);
        } else if p.hovered(row) {
            p.round(row, rad, c.hover);
        }
        p.text(
            row.x + 2 * cw,
            row.y + ch / 4,
            title,
            c.fg,
            i == section,
            15,
        );
        p.hit(row, hit(SetHit::Section(i)));
    }
    // Options.
    let x0 = r.x + left_w + 2 * cw;
    let right = r.x + r.w - 2 * cw;
    let row_h = ch * 2 + ch / 2;
    let list_h = r.h.saturating_sub(top - r.y + foot_h);
    let visible = (list_h / row_h).max(1);
    let first = selected.saturating_sub(visible - 1);
    let mut y = top;
    for (i, row) in rows.iter().enumerate().skip(first).take(visible) {
        let rr = Rect {
            x: x0 - cw,
            y,
            w: right + cw - (x0 - cw),
            h: row_h,
        };
        let rad = p.radius();
        if i == selected {
            p.round(rr, rad, c.selected);
        } else if p.hovered(rr) {
            p.round(rr, rad, c.hover);
        }
        p.hit(rr, hit(SetHit::Row(i)));
        // The control, right-aligned.
        let cy = y + (row_h - ch) / 2;
        let ctrl_left = match row.kind {
            K::Bool => {
                let on = row.value == "on";
                let sw = Rect {
                    x: right - (ch * 2 - ch / 4),
                    y: cy,
                    w: ch * 2 - ch / 4,
                    h: ch,
                };
                p.switch(sw, on);
                p.hit(sw, hit(SetHit::Step(i, 1)));
                sw.x
            }
            K::Choice(_) | K::Number { .. } => {
                let (minus, plus) = match row.kind {
                    K::Choice(_) => ("‹", "›"),
                    _ => ("−", "+"),
                };
                let value = if row.value.is_empty() {
                    "none"
                } else {
                    row.value
                };
                let vn = value.chars().count().min(22);
                let total = vn + 6;
                let x = right - total * cw;
                let less = Rect {
                    x,
                    y: cy - ch / 4,
                    w: 2 * cw,
                    h: ch + ch / 2,
                };
                let more = Rect {
                    x: right - 2 * cw,
                    ..less
                };
                for (b, label, d) in [(less, minus, -1), (more, plus, 1)] {
                    let hb = if p.hovered(b) {
                        mix(bg, c.fg, 0.15)
                    } else {
                        mix(bg, c.fg, 0.07)
                    };
                    let rad = p.radius();
                    p.round(b, rad, hb);
                    let sym = match label {
                        "‹" => "chevron.left",
                        "›" => "chevron.right",
                        "−" => "minus",
                        _ => "plus",
                    };
                    let sz = p.symbol_px() * 3 / 4;
                    let (sx, sy) = (b.x + (b.w - sz) / 2, b.y + (b.h - sz) / 2);
                    if !p.symbol(sym, sx, sy, sz, c.fg, crate::symbols::Weight::Medium) {
                        p.text(b.x + cw / 2, cy, label, c.fg, true, 1);
                    }
                    p.hit(b, hit(SetHit::Step(i, d)));
                }
                p.text(x + 3 * cw, cy, value, c.fg, false, vn);
                x
            }
        };
        let room = ctrl_left.saturating_sub(x0 + cw) / cw;
        p.text(x0, y + ch / 4, row.title, c.fg, true, room);
        p.text(x0, y + ch / 4 + ch, row.help, c.dim, false, room);
        y += row_h;
    }
    // Footer buttons, right-aligned.
    let fy = r.y + r.h - foot_h;
    p.fill(
        Rect {
            x: r.x,
            y: fy,
            w: r.w,
            h: px,
        },
        c.line,
    );
    let mut x = r.x + r.w - cw;
    for (label, h) in footer.iter().rev() {
        x -= (label.chars().count() + 2) * cw;
        p.button(x, fy + ch / 2, ch, label, c.fg, h.clone());
        x -= cw;
    }
    p.text(
        r.x + 2 * cw,
        fy + ch / 2,
        "↑↓ choose\u{2003} ←→ change\u{2003} Tab section\u{2003} esc close",
        c.dim,
        false,
        (x.saturating_sub(r.x) / cw).saturating_sub(3),
    );
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::sidebar::{self, AgentInfo, BackgroundInfo, SpaceInfo};

    /// Writes a frame as PNG when SILK_SNAPSHOT_DIR is set, to look at.
    pub fn snapshot(name: &str, buf: &[u32], w: usize, h: usize) {
        let Ok(dir) = std::env::var("SILK_SNAPSHOT_DIR") else {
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
                name: "silk".into(),
                detail: "feat/herdr".into(),
                at: 1u8,
                current: true,
                mark: None,
                tabs: vec![],
                child: false,
            },
            SpaceInfo {
                name: "api".into(),
                detail: "main".into(),
                at: 2,
                current: false,
                mark: Some("●"),
                tabs: vec![],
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
            },
            AgentInfo {
                state: "working".into(),
                app: "codex".into(),
                place: "silk".into(),
                progress: Some(40),
                at: Click::Pane(1, 8),
            },
            AgentInfo {
                state: "done".into(),
                app: "pi".into(),
                place: "silk".into(),
                progress: None,
                at: Click::Pane(1, 9),
            },
        ];
        let bg = vec![BackgroundInfo {
            id: "t9".into(),
            label: "web server".into(),
            place: "~".into(),
        }];
        sidebar::build(&spaces, &agents, &bg, &[])
    }

    fn theme() -> Theme {
        crate::config::Theme::builtin("silk").unwrap()
    }

    #[test]
    fn sidebar_draws_cards_and_records_hits() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 32, r.cell_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let c = Colors::of(&theme);
        let mut frame = Frame::pixels(&mut buf, w, h);
        let rows = rows();
        let mut p = Painter {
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
        sidebar(&mut p, area, &rows, &footer, &to_hit, T::None);
        let hits = std::mem::take(&mut p.hits);
        assert_eq!(hits[0].1, T::None, "the whole sidebar first");
        let rows_hit: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(rows_hit.contains(&&T::Row("NewSpace".into())), "SPACES +");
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
    fn hovered_background_row_stays_clickable() {
        // The × shows under the mouse; the rest of the row must still
        // open the terminal (a press is always over a hovered row).
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 32, r.cell_h * 30);
        let mut buf = vec![0u32; w * h];
        let c = Colors::of(&theme());
        let mut frame = Frame::pixels(&mut buf, w, h);
        let rows = rows();
        let to_hit = |c: &Click<u8, u8>| T::Row(format!("{c:?}"));
        let area = Rect { x: 0, y: 0, w, h };
        // Where the row is: a first pass without hover.
        let row = {
            let mut p = Painter {
                r: &mut r,
                frame: &mut frame,
                c,
                hover: None,
                tick: 0,
                hits: Vec::new(),
                glass: false,
            };
            sidebar(&mut p, area, &rows, &[], &to_hit, T::None);
            p.hits
                .iter()
                .find(|h| h.1 == T::Row("Terminal(\"t9\")".into()))
                .expect("background row")
                .0
        };
        let mut p = Painter {
            r: &mut r,
            frame: &mut frame,
            c,
            hover: Some(((row.x + 4) as f64, (row.y + row.h / 2) as f64)),
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        sidebar(&mut p, area, &rows, &[], &to_hit, T::None);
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
                note: "",
            },
            UsageItem {
                name: "Codex",
                icon: crate::icons::find("codex"),
                five_hour: None,
                week: None,
                note: "no data yet",
            },
        ];
        // Wide: everything; narrow: reset times and meters drop, both stay.
        for cells in [120, 46] {
            let (w, h) = (r.cell_w * cells, r.cell_h * 2);
            let mut buf = vec![0u32; w * h];
            let mut frame = Frame::pixels(&mut buf, w, h);
            let c = Colors::of(&theme());
            let mut p = Painter {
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
        let (w, h) = (r.cell_w * cells_w, r.cell_h * cells_h);
        let mut buf = vec![0u32; w * h];
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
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
    fn space_form_draws_fields_and_buttons() {
        use crate::spaceform::{Field, SpaceForm};
        let mut f = SpaceForm::new("/tmp", vec![("Claude Code".into(), "claude".into())]);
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
    }

    #[test]
    fn tab_bar_hits_and_alert_tint() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 80, r.cell_h * 2);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let tabs = [
            TabChip {
                title: "zsh",
                agent: None,
                icon: None,
                current: true,
            },
            TabChip {
                title: "claude",
                agent: Some(("●", Tone::Alert)),
                icon: crate::icons::find("claude"),
                current: false,
            },
        ];
        let mut p = Painter {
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
    fn header_and_toasts() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 70, r.cell_h * 12);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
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
            "~/silk",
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
        toasts(
            &mut p,
            area,
            &[Toast {
                title: "claude needs you",
                body: "api · zsh",
                tone: Tone::Alert,
                icon: crate::icons::find("claude"),
            }],
            &|i, c| T::Tab(i, c),
        );
        let hits = std::mem::take(&mut p.hits);
        let kinds: Vec<&T> = hits.iter().map(|h| &h.1).collect();
        assert!(kinds.contains(&&T::Foot("close")));
        assert!(kinds.contains(&&T::Tab(0, false)) && kinds.contains(&&T::Tab(0, true)));
        // The header's close button is at the right end.
        let close = hits.iter().find(|h| h.1 == T::Foot("close")).unwrap().0;
        assert_eq!(close.x + close.w, w);
        snapshot("header_toast", &buf, w, h);
    }

    #[test]
    fn palette_rows_are_clickable_and_scroll_to_selection() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 90, r.cell_h * 30);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let rows: Vec<(String, String, Option<&'static crate::icons::Icon>)> = (0..20)
            .map(|i| {
                // One row with a logo.
                let icon = (i == 16).then(|| crate::icons::find("codex")).flatten();
                (format!("Command {i}"), "cmd+k".to_string(), icon)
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
        assert_eq!(shown.len(), 14);
        assert_eq!(*shown.last().unwrap(), 17, "the selection is in view");
        snapshot("palette", &buf, w, h);
    }

    #[test]
    fn settings_controls_step_values() {
        use crate::settings::Kind;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 100, r.cell_h * 36);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
            r: &mut r,
            frame: &mut frame,
            c: Colors::of(&theme),
            hover: None,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let b = Kind::Bool;
        let ch = Kind::Choice(vec!["silk".into(), "ember".into()]);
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
                value: "silk",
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
            &rows,
            1,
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
    fn side_list_scrolls_and_hits_rows() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 34, r.cell_h * 10);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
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
                text: n,
                depth: 0,
                bold: false,
            })
            .collect();
        side_list(
            &mut p,
            Rect { x: 0, y: 0, w, h },
            "CHANGES  30",
            "",
            &rows,
            5,
            &|i| T::Tab(i, false),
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
        snapshot("side_list", &buf, w, h);
    }

    #[test]
    fn narrow_sidebar_footer_keeps_buttons_inside() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        // 14 cells: "Go To" fits, "Settings" after it doesn't.
        let (w, h) = (r.cell_w * 14, r.cell_h * 10);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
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
        );
        let foot: Vec<&(Rect, T)> = p
            .hits
            .iter()
            .filter(|h| matches!(h.1, T::Foot(_)))
            .collect();
        assert_eq!(foot.len(), 1, "only what fits");
        assert_eq!(foot[0].1, T::Foot("goto"));
        assert!(
            foot.iter().all(|h| h.0.x + h.0.w <= w),
            "nothing past the edge"
        );
    }

    #[test]
    fn empty_screen_buttons() {
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let (w, h) = (r.cell_w * 60, r.cell_h * 20);
        let mut buf = vec![0u32; w * h];
        let theme = theme();
        let mut frame = Frame::pixels(&mut buf, w, h);
        let mut p = Painter {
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
            &[("New Terminal", T::New)],
        );
        let b = p.hits.iter().find(|h| h.1 == T::New).expect("button").0;
        let mid = b.x + b.w / 2;
        assert!(mid.abs_diff(w / 2) <= r.cell_w, "centered");
        snapshot("empty_screen", &buf, w, h);
    }
}
