//! Appear animations for Ringmaster's panels (menus, palette, settings, toasts):
//! a fade plus a short move driven by a spring, like SwiftUI's default
//! spring (about 0.3 s, a hint of overshoot). With Reduce Motion on (System
//! Settings > Accessibility > Display) panels only fade. Pure: the window
//! keeps when each panel opened and asks `appear` every frame.

use std::collections::HashMap;
use std::time::{Duration, Instant};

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

    /// Forgets panels not drawn since the last call; whether any drawn one
    /// is still moving (draw again soon).
    pub fn end_frame(&mut self, now: Instant) -> bool {
        self.opened.retain(|_, (_, seen)| std::mem::take(seen));
        self.opened
            .values()
            .any(|(at, _)| now.saturating_duration_since(*at) < SETTLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
