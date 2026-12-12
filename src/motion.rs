//! Appear animations for Ringmaster's panels (menus, palette, settings, toasts):
//! a fade plus a short move driven by a spring, like SwiftUI's default
//! spring (about 0.3 s, a hint of overshoot). With Reduce Motion on (System
//! Settings > Accessibility > Display) panels only fade. Pure: the window
//! keeps when each panel opened and asks `appear` every frame.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::engine::scene::Drawn;

/// How long the spring takes to settle (and the panel to stop moving).
pub const SETTLE: Duration = Duration::from_millis(420);
/// The fade is quicker than the move: the panel is readable at once.
const FADE: f64 = 0.14;
/// The spring: response (period of the undamped spring) and damping ratio.
const RESPONSE: f64 = 0.3;
const DAMPING: f64 = 0.82;

/// Where a spring started at 0 and pulled to 1 is after `t` seconds
/// (underdamped: it passes 1 a little and comes back).
pub fn spring(t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    let w0 = std::f64::consts::TAU / RESPONSE;
    let wd = w0 * (1.0 - DAMPING * DAMPING).sqrt();
    let decay = (-DAMPING * w0 * t).exp();
    1.0 - decay * ((wd * t).cos() + DAMPING * w0 / wd * (wd * t).sin())
}

/// How long a closed panel takes to fade out.
pub const EXIT: Duration = Duration::from_millis(150);

/// A panel closed `age` ago that came in from `from`: it fades out and
/// slips back half the way it came (only fades with Reduce Motion). None
/// once it's gone.
pub fn exit_look(age: Duration, from: (isize, isize), reduce_motion: bool) -> Option<Look> {
    if age >= EXIT {
        return None;
    }
    let t = age.as_secs_f64() / EXIT.as_secs_f64();
    // Ease in: it starts leaving slowly, then goes.
    let left = 1.0 - t * t;
    let fade = (255.0 * left).round() as u8;
    let shift = if reduce_motion {
        (0, 0)
    } else {
        let k = t * t * 0.5;
        (
            (from.0 as f64 * k).round() as isize,
            (from.1 as f64 * k).round() as isize,
        )
    };
    Some(Look {
        fade,
        shift,
        moving: true,
    })
}

/// How long the sidebar takes to fold away or open.
pub const FOLD: Duration = Duration::from_millis(220);

/// How much of a folding (`opening` false) or opening block shows after
/// `t` of `FOLD` (0 to 1): ease-out, fast at first and settling at the end.
pub fn fold(t: f64, opening: bool) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    if opening { eased } else { 1.0 - eased }
}

/// Where in a fold (0 to 1) `fold` gives `shown`: a fold that reverses
/// halfway starts there, so the width doesn't jump.
pub fn fold_resume(shown: f64, opening: bool) -> f64 {
    let left = if opening { 1.0 - shown } else { shown };
    (1.0 - left.clamp(0.0, 1.0).cbrt()).clamp(0.0, 1.0)
}

/// A panel's look this frame: see-through `fade` (255 = solid), moved by
/// `shift` pixels; `moving` while it isn't settled yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub fade: u8,
    pub shift: (isize, isize),
    pub moving: bool,
}

impl Look {
    pub const STILL: Look = Look {
        fade: 255,
        shift: (0, 0),
        moving: false,
    };
}

/// A panel opened `age` ago that comes in from `from` pixels away.
pub fn look(age: Duration, from: (isize, isize), reduce_motion: bool) -> Look {
    if age >= SETTLE {
        return Look::STILL;
    }
    let t = age.as_secs_f64();
    // Ease out (smoothstep) for the fade.
    let f = (t / FADE).clamp(0.0, 1.0);
    let fade = (255.0 * f * f * (3.0 - 2.0 * f)).round() as u8;
    let shift = if reduce_motion {
        (0, 0)
    } else {
        let left = 1.0 - spring(t);
        (
            (from.0 as f64 * left).round() as isize,
            (from.1 as f64 * left).round() as isize,
        )
    };
    Look {
        fade,
        shift,
        moving: true,
    }
}

/// When each shown panel opened. Every frame asks `look` for the panels it
/// draws; `end_frame` forgets the ones not drawn, so opening one again
/// animates again.
#[derive(Default)]
pub struct Appear {
    opened: HashMap<String, (Instant, bool)>,
    /// What each shown panel drew last, and where it came in from.
    drawn: HashMap<String, (Drawn, (isize, isize))>,
    /// Closed panels fading out: key, last drawing, direction, since.
    leaving: Vec<(String, Drawn, (isize, isize), Instant)>,
}

impl Appear {
    /// The look of panel `key` (drawn this frame) at `now`.
    pub fn look(
        &mut self,
        key: &str,
        now: Instant,
        from: (isize, isize),
        reduce_motion: bool,
    ) -> Look {
        let entry = self.opened.entry(key.to_string()).or_insert((now, false));
        entry.1 = true;
        look(now.saturating_duration_since(entry.0), from, reduce_motion)
    }

    /// Keeps what panel `key` (drawn this frame, coming in from `from`)
    /// drew, for its exit.
    pub fn keep(&mut self, key: &str, drawn: Drawn, from: (isize, isize)) {
        if drawn.is_empty() {
            return;
        }
        self.drawn.insert(key.to_string(), (drawn, from));
    }

    /// Panels shown last frame but not drawn this one start leaving; the
    /// ones still fading, with their look now (draw them last).
    pub fn leaving(&mut self, now: Instant, reduce_motion: bool) -> Vec<(&Drawn, Look)> {
        let gone: Vec<String> = self
            .opened
            .iter()
            .filter(|(_, (_, seen))| !seen)
            .map(|(k, _)| k.clone())
            .collect();
        for key in gone {
            if let Some((d, from)) = self.drawn.remove(&key) {
                self.leaving.push((key, d, from, now));
            }
        }
        // A panel shown again doesn't also fade out.
        let opened = &self.opened;
        self.leaving.retain(|(key, _, from, at)| {
            !opened.get(key).is_some_and(|(_, seen)| *seen)
                && exit_look(now.saturating_duration_since(*at), *from, reduce_motion).is_some()
        });
        self.leaving
            .iter()
            .filter_map(|(_, d, from, at)| {
                let l = exit_look(now.saturating_duration_since(*at), *from, reduce_motion)?;
                Some((d, l))
            })
            .collect()
    }

    /// Forgets panels not drawn since the last call; whether any drawn one
    /// is still moving or a closed one still fading (draw again soon).
    pub fn end_frame(&mut self, now: Instant) -> bool {
        self.opened.retain(|_, (_, seen)| std::mem::take(seen));
        let opened = &self.opened;
        self.drawn.retain(|k, _| opened.contains_key(k));
        !self.leaving.is_empty()
            || self
                .opened
                .values()
                .any(|(at, _)| now.saturating_duration_since(*at) < SETTLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::scene::Prim;

    fn one_rect() -> Drawn {
        let mut d = Drawn::default();
        d.layers[2].push(Prim::Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            color: 0,
            alpha: 255,
        });
        d
    }

    #[test]
    fn a_closed_panel_fades_out_then_is_gone() {
        let mut a = Appear::default();
        let t0 = Instant::now();
        a.look("popup", t0, (0, -8), false);
        a.keep("popup", one_rect(), (0, -8));
        assert!(a.leaving(t0, false).is_empty(), "still shown");
        a.end_frame(t0);
        // Next frame: not drawn = closed.
        let t1 = t0 + Duration::from_millis(16);
        let l = a.leaving(t1, false);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].1.fade, 255, "starts as it was");
        assert!(a.end_frame(t1), "draw again while it fades");
        let mid = a.leaving(t1 + EXIT / 2, false);
        assert!(mid[0].1.fade < 255 && mid[0].1.fade > 0);
        assert!(mid[0].1.shift.1 < 0, "slips back up where it came from");
        assert!(a.leaving(t1 + EXIT, false).is_empty());
        assert!(!a.end_frame(t1 + EXIT));
    }

    #[test]
    fn a_panel_opened_again_does_not_also_fade() {
        let mut a = Appear::default();
        let t0 = Instant::now();
        a.look("palette", t0, (0, -12), false);
        a.keep("palette", one_rect(), (0, -12));
        a.end_frame(t0);
        let t1 = t0 + Duration::from_millis(16);
        assert_eq!(a.leaving(t1, false).len(), 1);
        a.end_frame(t1);
        let t2 = t1 + Duration::from_millis(16);
        a.look("palette", t2, (0, -12), false);
        assert!(a.leaving(t2, false).is_empty());
    }

    #[test]
    fn reduce_motion_exits_only_fade() {
        let l = exit_look(EXIT / 2, (0, 40), true).unwrap();
        assert_eq!(l.shift, (0, 0));
        assert!(l.fade < 255);
    }

    #[test]
    fn fold_eases_out_both_ways() {
        assert_eq!(fold(0.0, false), 1.0);
        assert_eq!(fold(1.0, false), 0.0);
        assert_eq!(fold(0.0, true), 0.0);
        assert_eq!(fold(1.0, true), 1.0);
        // Out of range clamps (a late frame, a clock step).
        assert_eq!(fold(1.7, true), 1.0);
        assert_eq!(fold(-0.2, false), 1.0);
        // Ease-out: more than half done at half time, always moving one way.
        assert!(fold(0.5, true) > 0.8);
        let mut last = 0.0;
        for i in 1..=20 {
            let v = fold(f64::from(i) / 20.0, true);
            assert!(v >= last);
            last = v;
        }
    }

    #[test]
    fn a_reversed_fold_starts_where_the_width_is() {
        for shown in [0.0, 0.1, 0.37, 0.5, 0.9, 1.0] {
            for opening in [true, false] {
                let t = fold_resume(shown, opening);
                assert!((0.0..=1.0).contains(&t));
                let back = fold(t, opening);
                assert!((back - shown).abs() < 1e-9, "{shown} {opening}: {back}");
            }
        }
        // From fully shown, folding starts at the beginning; opening from
        // hidden too.
        assert_eq!(fold_resume(1.0, false), 0.0);
        assert_eq!(fold_resume(0.0, true), 0.0);
    }

    #[test]
    fn the_spring_settles_with_a_little_overshoot() {
        assert_eq!(spring(0.0), 0.0);
        assert!(spring(0.05) > 0.0 && spring(0.05) < 1.0, "on its way");
        let peak = (1..60)
            .map(|i| spring(i as f64 / 100.0))
            .fold(0.0, f64::max);
        assert!(peak > 1.0 && peak < 1.05, "overshoots a hint: {peak}");
        assert!((spring(SETTLE.as_secs_f64()) - 1.0).abs() < 0.01, "settled");
    }

    #[test]
    fn panels_fade_and_move_in_then_stay() {
        let from = (0, -20);
        let start = look(Duration::ZERO, from, false);
        assert_eq!(start.fade, 0);
        assert_eq!(start.shift, (0, -20));
        let mid = look(Duration::from_millis(70), from, false);
        assert!(mid.fade > 0 && mid.fade < 255 && mid.moving);
        assert!(mid.shift.1 > -20 && mid.shift.1 < 0, "{:?}", mid.shift);
        assert_eq!(look(SETTLE, from, false), Look::STILL);
        // Reduce Motion: a fade only.
        let calm = look(Duration::from_millis(70), from, true);
        assert_eq!(calm.shift, (0, 0));
        assert!(calm.fade < 255);
    }

    #[test]
    fn panels_animate_again_after_closing() {
        let mut a = Appear::default();
        let t0 = Instant::now();
        assert_eq!(a.look("menu", t0, (0, 10), false).fade, 0);
        assert!(a.end_frame(t0), "still moving");
        let later = t0 + SETTLE;
        assert_eq!(a.look("menu", later, (0, 10), false), Look::STILL);
        assert!(!a.end_frame(later));
        // Not drawn for a frame (closed): forgotten.
        assert!(!a.end_frame(later));
        assert_eq!(a.look("menu", later, (0, 10), false).fade, 0, "fresh");
    }
}
