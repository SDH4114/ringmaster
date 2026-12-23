//! Tooltips: what a button does, said once the mouse has rested on it.
//! Timing and place are here (pure), `chrome::tooltip` draws.

use crate::engine::layout::Rect;
use std::time::{Duration, Instant};

/// How long the mouse rests before a tooltip shows.
pub const AFTER: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Shows at this time.
    Waits(Instant),
    Shown,
    /// Clicked, typed or scrolled: nothing until the mouse goes elsewhere.
    Spent,
}

/// What the mouse rests on.
#[derive(Debug)]
pub struct Rest<T> {
    on: Option<(T, State)>,
}

impl<T> Default for Rest<T> {
    fn default() -> Rest<T> {
        Rest { on: None }
    }
}

impl<T: PartialEq> Rest<T> {
    /// The mouse moved and is over `what`. True: the one shown goes away.
    pub fn moved(&mut self, what: Option<T>, now: Instant) -> bool {
        let was = self.shown().is_some();
        let same = self.on.as_ref().map(|(t, _)| t) == what.as_ref();
        self.on = match (self.on.take(), what) {
            (Some((t, State::Waits(_))), Some(_)) if same => Some((t, State::Waits(now + AFTER))),
            (old, _) if same => old,
            (_, what) => what.map(|t| (t, State::Waits(now + AFTER))),
        };
        was && !same
    }

    /// A click, a key or the wheel. True: the one shown goes away.
    pub fn used(&mut self) -> bool {
        let was = self.shown().is_some();
        if let Some((_, state)) = &mut self.on {
            *state = State::Spent;
        }
        was
    }

    /// The mouse left the window. True: the one shown goes away.
    pub fn left(&mut self) -> bool {
        let was = self.shown().is_some();
        self.on = None;
        was
    }

    /// When to look again; None while nothing waits.
    pub fn due(&self) -> Option<Instant> {
        match self.on {
            Some((_, State::Waits(at))) => Some(at),
            _ => None,
        }
    }

    /// True: the time has come, one shows from now on.
    pub fn ripe(&mut self, now: Instant) -> bool {
        let due = self.due().is_some_and(|at| at <= now);
        if let Some((_, state)) = self.on.as_mut().filter(|_| due) {
            *state = State::Shown;
        }
        due
    }

    /// What the tooltip that shows is about.
    pub fn shown(&self) -> Option<&T> {
        match &self.on {
            Some((t, State::Shown)) => Some(t),
            _ => None,
        }
    }
}

/// Where a `w` × `h` tooltip about `at` goes: under it, else over it, else
/// beside it, `gap` away and inside `within`. None: no room that wouldn't
/// cover it.
pub fn place(within: Rect, at: Rect, w: usize, h: usize, gap: usize) -> Option<Rect> {
    let (right, bottom) = (within.x + within.w, within.y + within.h);
    if w > within.w || h > within.h {
        return None;
    }
    let middle = |from: usize, len: usize, own: usize, low: usize, high: usize| {
        (from + len / 2)
            .saturating_sub(own / 2)
            .clamp(low, high - own)
    };
    let x = middle(at.x, at.w, w, within.x, right);
    let y = middle(at.y, at.h, h, within.y, bottom);
    let above = at.y.checked_sub(h + gap).filter(|y| *y >= within.y);
    let left = at.x.checked_sub(w + gap).filter(|x| *x >= within.x);
    let (below, beside) = (at.y + at.h + gap, at.x + at.w + gap);
    let (x, y) = if below + h <= bottom {
        (x, below)
    } else if let Some(y) = above {
        (x, y)
    } else if beside + w <= right {
        (beside, y)
    } else {
        (left?, y)
    };
    Some(Rect { x, y, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_after_a_rest_and_goes_with_the_mouse() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r: Rest<u8> = Rest::default();
        assert_eq!(r.due(), None, "no timer while nothing waits");
        assert!(!r.moved(Some(1), ms(0)));
        assert_eq!(r.due(), Some(ms(500)));
        assert!(!r.ripe(ms(499)));
        // Still moving over it: not at rest yet.
        r.moved(Some(1), ms(400));
        assert!(!r.ripe(ms(600)));
        assert!(r.ripe(ms(900)));
        assert_eq!((r.shown(), r.due()), (Some(&1), None));
        assert!(!r.ripe(ms(2000)), "once");
        // It stays while the mouse stays on the button.
        assert!(!r.moved(Some(1), ms(2100)));
        assert_eq!(r.shown(), Some(&1));
        // The next button waits anew.
        assert!(r.moved(Some(2), ms(2200)));
        assert_eq!((r.shown(), r.due()), (None, Some(ms(2700))));
        assert!(!r.moved(None, ms(2300)));
        assert_eq!(r.due(), None);
    }

    #[test]
    fn a_click_ends_it_until_the_mouse_was_elsewhere() {
        let t = Instant::now();
        let mut r: Rest<u8> = Rest::default();
        r.moved(Some(1), t);
        assert!(!r.used(), "nothing showed yet");
        assert_eq!(r.due(), None);
        r.moved(Some(1), t);
        assert_eq!(r.due(), None, "still the clicked one");
        r.moved(None, t);
        r.moved(Some(1), t);
        assert!(r.ripe(t + AFTER));
        assert!(r.used() && !r.used());
        r.moved(Some(2), t);
        r.ripe(t + AFTER);
        assert!(r.left() && r.shown().is_none() && r.due().is_none());
    }

    #[test]
    fn never_covers_what_it_explains_and_stays_inside() {
        let win = Rect {
            x: 0,
            y: 0,
            w: 300,
            h: 200,
        };
        let at = |x, y| Rect { x, y, w: 20, h: 20 };
        let put = |x, y| place(win, at(x, y), 100, 24, 4).unwrap();
        assert_eq!(
            put(140, 50),
            Rect {
                x: 100,
                y: 74,
                w: 100,
                h: 24
            }
        );
        assert_eq!(put(0, 50).x, 0, "not past the left edge");
        assert_eq!(put(280, 50).x, 200, "nor the right one");
        assert_eq!(put(140, 180).y, 152, "over it at the bottom");
        for x in (0..=280).step_by(20) {
            for y in (0..=180).step_by(10) {
                let r = put(x, y);
                assert!(!r.overlaps(&at(x, y)), "{x} {y}");
                assert!(r.x + r.w <= 300 && r.y + r.h <= 200);
            }
        }
        // As tall as the window: beside it. No room at all: none.
        let tall = Rect {
            x: 10,
            y: 0,
            w: 20,
            h: 200,
        };
        assert_eq!(place(win, tall, 100, 24, 4).unwrap().x, 34);
        assert_eq!(place(win, win, 100, 24, 4), None);
        assert_eq!(place(win, at(0, 0), 301, 24, 4), None);
    }
}
