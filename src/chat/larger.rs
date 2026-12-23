//! A diagram over the whole chat: the wheel makes it bigger, the mouse or
//! two fingers move it, Esc or Close puts it away.

use std::rc::Rc;

use super::dock::Press;
use super::page::{Area, Style};
use super::text;
use super::view;
use crate::chrome::Painter;
use crate::diagram::{self, Ink, Picture};
use crate::engine::layout::Rect;
use crate::engine::render::mix;

const LEAST: f32 = 0.2;
const MOST: f32 = 5.0;
const STEP: f32 = 1.15;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Smaller,
    /// Back to its natural size.
    Natural,
    Bigger,
    Fit,
    Close,
}

pub struct Larger {
    lang: Rc<str>,
    text: Rc<str>,
    /// None: as big as fits.
    zoom: Option<f32>,
    /// What part of the picture is in the middle of the view, 0 to 1.
    middle: (f32, f32),
    /// From the last picture: the zoom it had, its size, the place for it,
    /// the whole view, the buttons.
    shown: f32,
    size: (f32, f32),
    canvas: Rect,
    area: Rect,
    pub buttons: Vec<(Rect, Button)>,
    /// Where the mouse holds it.
    held: Option<(f64, f64)>,
    pressed: Option<Button>,
}

impl Larger {
    pub fn new(lang: Rc<str>, text: Rc<str>) -> Larger {
        Larger {
            lang,
            text,
            zoom: None,
            middle: (0.5, 0.5),
            shown: 1.0,
            size: (1.0, 1.0),
            canvas: Rect::default(),
            area: Rect::default(),
            buttons: Vec::new(),
            held: None,
            pressed: None,
        }
    }

    fn picture(&self, s: Style, zoom: f32) -> Option<Rc<Picture>> {
        let ink = Ink::new(s.theme, s.c.bg, s.c.tint, s.u * zoom);
        diagram::picture(&self.lang, &self.text, ink, f32::MAX)
    }

    /// False: there is nothing to show.
    pub fn draw<H: Clone>(&mut self, p: &mut Painter<H>, area: Rect, s: Style) -> bool {
        self.area = area;
        p.fill(area, s.c.bg);
        let head = (s.pt(40.0) as usize).min(area.h);
        self.canvas = Rect {
            y: area.y + head,
            h: area.h - head,
            ..area
        };
        let Some(natural) = self.picture(s, 1.0) else {
            return false;
        };
        let zoom = self.zoom.unwrap_or_else(|| {
            let (w, h) = (self.canvas.w as f32, self.canvas.h as f32);
            let pad = s.pt(24.0);
            let fit = ((w - pad) / natural.w).min((h - pad) / natural.h);
            fit.clamp(LEAST, 2.0)
        });
        let Some(pic) = self.picture(s, zoom) else {
            return false;
        };
        (self.shown, self.size) = (zoom, (pic.w, pic.h));
        self.settle();
        let (x, y) = self.corner();
        diagram::paint(p, &pic, x, y, self.canvas);
        self.bar(p, s, head as f32);
        true
    }

    fn bar<H: Clone>(&mut self, p: &mut Painter<H>, s: Style, head: f32) {
        let a = self.area;
        let line = Area::new(
            a.x as f32,
            a.y as f32 + head - s.pt(1.0),
            a.w as f32,
            s.pt(1.0),
        );
        view::round(p, line, 0.0, s.edge(), 255);
        self.buttons.clear();
        let percent = format!("{:.0}%", self.shown * 100.0);
        let look = s.look(12.0, s.c.fg);
        let (high, gap) = (s.pt(24.0), s.pt(5.0));
        let y = a.y as f32 + ((head - high) / 2.0).round();
        let mut x = (a.x + a.w) as f32 - s.pt(12.0);
        for (words, button) in [
            ("Close", Button::Close),
            ("Fit", Button::Fit),
            ("+", Button::Bigger),
            (&percent, Button::Natural),
            ("−", Button::Smaller),
        ] {
            let tw = text::width(words, &look);
            let w = match button {
                Button::Natural => s.pt(48.0),
                Button::Bigger | Button::Smaller => high,
                _ => (tw + s.pt(20.0)).ceil(),
            };
            x -= w;
            let r = Rect {
                x: x.max(0.0) as usize,
                y: y.max(0.0) as usize,
                w: w as usize,
                h: high as usize,
            };
            let fill = mix(s.c.bg, s.c.fg, if p.hovered(r) { 0.2 } else { 0.11 });
            let at = Area::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            view::round(p, at, s.pt(6.0), fill, 255);
            view::put(p, at.x + (w - tw) / 2.0, at.y, high, words, &look, w);
            self.buttons.push((r, button));
            x -= gap;
        }
        let left = a.x as f32 + s.pt(16.0);
        let room = x - left;
        let title = s.look(13.0, s.c.fg).bold();
        let name = "Diagram";
        let tw = text::width(name, &title);
        if room < tw {
            return;
        }
        view::put(p, left, y, high, name, &title, room);
        let hint = match cfg!(target_os = "macos") {
            true => "Drag to move, ⌘ and scroll to zoom, Esc to close",
            false => "Drag to move, Ctrl and scroll to zoom, Esc to close",
        };
        let look = s.look(11.5, s.c.dim);
        let hx = left + tw + s.pt(12.0);
        if text::width(hint, &look) <= x - hx {
            view::put(p, hx, y, high, hint, &look, x - hx);
        }
    }

    /// Where the picture's corner is on the screen.
    fn corner(&self) -> (f32, f32) {
        let c = self.canvas;
        let mid = (c.x as f32 + c.w as f32 / 2.0, c.y as f32 + c.h as f32 / 2.0);
        (
            mid.0 - self.middle.0 * self.size.0,
            mid.1 - self.middle.1 * self.size.1,
        )
    }

    /// Keeps the picture on the screen: a small one in the middle, a big
    /// one without room beside it.
    fn settle(&mut self) {
        let keep = |at: f32, size: f32, room: usize| {
            let half = room as f32 / 2.0 / size;
            match half >= 0.5 {
                true => 0.5,
                // A little past its edges is fine.
                false => at.clamp(half * 0.9, 1.0 - half * 0.9),
            }
        };
        self.middle = (
            keep(self.middle.0, self.size.0, self.canvas.w),
            keep(self.middle.1, self.size.1, self.canvas.h),
        );
    }

    /// Bigger or smaller around a point of the screen.
    fn scale(&mut self, by: f32, (x, y): (f64, f64)) {
        let zoom = (self.shown * by).clamp(LEAST, MOST);
        let real = zoom / self.shown;
        let c = self.canvas;
        // From the middle to the point, in parts of the picture.
        let part = |at: f64, from: usize, room: usize, size: f32| {
            (at as f32 - from as f32 - room as f32 / 2.0) / size
        };
        let dx = part(x, c.x, c.w, self.size.0);
        let dy = part(y, c.y, c.h, self.size.1);
        self.middle.0 += dx - dx / real;
        self.middle.1 += dy - dy / real;
        self.size = (self.size.0 * real, self.size.1 * real);
        (self.zoom, self.shown) = (Some(zoom), zoom);
        self.settle();
    }

    fn center(&self) -> (f64, f64) {
        let c = self.canvas;
        (c.x as f64 + c.w as f64 / 2.0, c.y as f64 + c.h as f64 / 2.0)
    }

    /// Zooms by turns of a mouse wheel, at the mouse.
    pub fn zoom(&mut self, turns: f32, at: (f64, f64)) {
        self.scale(STEP.powf(turns.clamp(-6.0, 6.0)), at);
    }

    pub fn shift(&mut self, dx: f32, dy: f32) {
        self.middle.0 -= dx / self.size.0;
        self.middle.1 -= dy / self.size.1;
        self.settle();
    }

    fn button(&self, x: f64, y: f64) -> Option<Button> {
        let mut all = self.buttons.iter();
        all.find(|(r, _)| r.contains(x, y)).map(|(_, b)| *b)
    }

    pub fn hot(&self, x: f64, y: f64) -> Option<Rect> {
        let mut all = self.buttons.iter();
        all.find(|(r, _)| r.contains(x, y)).map(|(r, _)| *r)
    }

    pub fn press(&mut self, x: f64, y: f64) {
        self.pressed = self.button(x, y);
        let on = self.pressed.is_none() && self.canvas.contains(x, y);
        self.held = on.then_some((x, y));
    }

    pub fn drag(&mut self, x: f64, y: f64) -> bool {
        let Some((fx, fy)) = self.held else {
            // Off a button lets it go.
            if self.pressed.is_some() && self.button(x, y) != self.pressed {
                self.pressed = None;
            }
            return false;
        };
        self.shift((x - fx) as f32, (y - fy) as f32);
        self.held = Some((x, y));
        true
    }

    /// The button was let go. False: it closes.
    pub fn release(&mut self) -> bool {
        self.held = None;
        match self.pressed.take() {
            Some(Button::Smaller) => self.scale(1.0 / STEP / STEP, self.center()),
            Some(Button::Bigger) => self.scale(STEP * STEP, self.center()),
            Some(Button::Natural) => self.scale(1.0 / self.shown, self.center()),
            Some(Button::Fit) => (self.zoom, self.middle) = (None, (0.5, 0.5)),
            Some(Button::Close) => return false,
            None => {}
        }
        true
    }

    /// A key while it is open. False: it closes.
    pub fn key(&mut self, k: &Press) -> bool {
        let far = self.canvas.h as f32 / 8.0;
        match k {
            Press::Esc => return false,
            Press::Up => self.shift(0.0, far),
            Press::Down => self.shift(0.0, -far),
            Press::Left => self.shift(far, 0.0),
            Press::Right => self.shift(-far, 0.0),
            Press::Text(t) => match t.as_str() {
                "+" | "=" => self.scale(STEP, self.center()),
                "-" => self.scale(1.0 / STEP, self.center()),
                "0" => (self.zoom, self.middle) = (None, (0.5, 0.5)),
                _ => {}
            },
            _ => {}
        }
        true
    }
}
