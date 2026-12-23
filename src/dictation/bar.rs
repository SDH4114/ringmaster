//! The bar over a terminal while somebody dictates into it: a terminal takes
//! only words that stay, so the unfinished ones stand here.

use super::Heard;
use crate::chrome::{Painter, Style};
use crate::engine::layout::Rect;
use crate::engine::render::mix;
use crate::symbols::Weight;

pub struct View<'a> {
    pub heard: &'a Heard,
    /// "Russian"
    pub language: &'a str,
    /// How loud it is, 0..1.
    pub level: f32,
    /// It listens (else the last words are being worked out).
    pub on: bool,
}

/// What a click does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// The bar itself: nothing.
    Bar,
    Language,
    Stop,
}

/// The end of `text` that fits, for text that grows at its end.
fn tail<H: Clone>(p: &Painter<H>, text: &str, room: usize) -> String {
    if p.label_w(text, Style::Body) <= room {
        return text.to_string();
    }
    let starts = text.char_indices().skip(1).map(|(i, _)| i);
    // Whole words, unless one alone is too long.
    let words = starts.filter(|i| text[..*i].ends_with(' '));
    for i in words {
        let t = format!("…{}", &text[i..]);
        if p.label_w(&t, Style::Body) <= room {
            return t;
        }
    }
    text.split(' ').next_back().unwrap_or(text).to_string()
}

/// Draws it at the bottom of `pane`. Returns its place.
pub fn draw<H: Clone>(p: &mut Painter<H>, pane: Rect, v: &View, hit: &dyn Fn(Hit) -> H) -> Rect {
    let c = p.c;
    let (cw, ch, px) = (p.cw(), p.ch(), p.px());
    let h = ch * 2;
    let margin = px * 10;
    let w = (px * 560)
        .max(cw * 40)
        .min(pane.w.saturating_sub(margin * 2));
    let r = Rect {
        x: pane.x + (pane.w - w) / 2,
        y: (pane.y + pane.h).saturating_sub(h + margin),
        w,
        h,
    };
    p.panel_radius(r, mix(c.chrome, c.fg, 0.03), h / 2);
    p.hit(r, hit(Hit::Bar));
    // The microphone, on a disc that grows with the voice.
    let gs = ch * 9 / 10;
    let gx = r.x + px * 16;
    let grow = (px as f32 * 5.0 * v.level.clamp(0.0, 1.0)) as usize;
    let d = gs + px * 6 + 2 * grow;
    let disc = Rect {
        x: gx + gs / 2 - (d / 2).min(gx + gs / 2),
        y: r.y + (h - d.min(h)) / 2,
        w: d.min(h),
        h: d.min(h),
    };
    if v.on {
        p.round_alpha(disc, disc.h / 2, c.tint, 70);
    }
    let color = if v.on { c.tint } else { c.dim };
    p.symbol(
        "mic.fill",
        gx,
        r.y + (h - gs) / 2,
        gs,
        color,
        Weight::Medium,
    );
    let b = ch + ch / 3;
    let mut right = r.x + r.w - px * 8 - b;
    p.icon_button(
        right,
        r.y + (h - b) / 2,
        b,
        "stop.fill",
        "■",
        c.fg,
        hit(Hit::Stop),
    );
    let tx = gx + gs + px * 14;
    // The language, as a button, where there is room for it.
    let lw = p.label_w(v.language, Style::Caption) + px * 16;
    if right.saturating_sub(tx) > lw + cw * 14 {
        right -= lw + px * 4;
        let l = Rect {
            x: right,
            y: r.y + (h - b) / 2,
            w: lw,
            h: b,
        };
        let over = p.hovered(l);
        if over {
            p.round_alpha(l, px * 6, c.fg, 26);
        }
        let color = if over { c.fg } else { c.dim };
        p.label(l.x + px * 8, r.y, h, v.language, color, Style::Caption, lw);
        p.hit(l, hit(Hit::Language));
    }
    let room = right.saturating_sub(tx + px * 8);
    let all = v.heard.all();
    if all.is_empty() {
        let words = if v.on {
            "Speak now…"
        } else {
            "One moment…"
        };
        p.label(tx, r.y, h, words, c.dim, Style::Body, room);
        return r;
    }
    let shown = tail(p, &all, room);
    let soft = mix(c.chrome, c.fg, 0.6);
    // Firm words first, the rest paler.
    let firm = shown.len().saturating_sub(v.heard.soft.len());
    let firm = shown.floor_char_boundary(firm);
    let used = p.label(tx, r.y, h, &shown[..firm], c.fg, Style::Body, room);
    let rest = &shown[firm..];
    let gap = match shown[..firm].ends_with(' ') {
        true => p.label_w(&shown[..firm], Style::Body).max(used),
        false => used,
    };
    p.label(
        tx + gap,
        r.y,
        h,
        rest,
        soft,
        Style::Body,
        room.saturating_sub(gap),
    );
    r
}
