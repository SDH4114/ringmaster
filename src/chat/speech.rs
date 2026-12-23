//! Dictation in the composer: the words that are heard stand at the caret,
//! the unfinished ones paler, and are replaced as they become clearer. All
//! of a dictation is one step to undo. The microphone's button is drawn here.

use super::field::Field;
use super::page::{Area, Style};
use super::text::{Look, Run};
use super::view::{round, symbol};
use crate::chrome::Painter;
use crate::dictation::{Heard, spaces};
use crate::engine::render::mix;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mic {
    /// No dictation on this system: no button.
    #[default]
    None,
    Off,
    /// macOS asks the person, or the last words are being worked out.
    Busy,
    /// It listens; how loud it is, 0..1 (0 with Reduce Motion).
    On(f32),
}

#[derive(Default)]
pub struct Speech {
    pub mic: Mic,
    words: Option<Words>,
}

/// Where the words of this dictation stand in the field.
#[derive(Default)]
struct Words {
    from: usize,
    text: String,
    /// How much of `text` is firm.
    firm: usize,
    /// Spaces around it, so it doesn't touch what was there.
    front: bool,
    back: bool,
    /// Nothing was put yet: they go where the caret is then.
    fresh: bool,
}

impl Speech {
    pub fn begin(&mut self) {
        self.words = Some(Words {
            fresh: true,
            ..Words::default()
        });
    }

    /// Puts what was heard so far in place of what was heard before. False:
    /// the text there is no longer the dictation's, nothing was changed.
    pub fn put(&mut self, field: &mut Field, heard: &Heard) -> bool {
        let Some(w) = &mut self.words else {
            return false;
        };
        let all = heard.all();
        if w.fresh {
            if all.is_empty() {
                return true;
            }
            let caret = field.caret();
            let (from, to) = field.selection().unwrap_or((caret, caret));
            (w.front, w.back) = spaces(&field.text()[..from], &field.text()[to..]);
            w.from = from;
        }
        let to = match w.fresh {
            true => field.selection().map_or(w.from, |(_, to)| to),
            false => w.from + w.text.len(),
        };
        if !w.fresh && field.text().get(w.from..to) != Some(w.text.as_str()) {
            self.words = None;
            return false;
        }
        let mut text = String::new();
        if !all.is_empty() {
            text.push_str(if w.front { " " } else { "" });
            text.push_str(&all);
        }
        // Up to the last firm word, with the space before the text.
        let firm = match heard.firm.is_empty() {
            true => 0,
            false => usize::from(w.front) + heard.firm.len(),
        };
        w.firm = match heard.soft.is_empty() {
            true => text.len(),
            false => firm,
        };
        if !all.is_empty() && w.back {
            text.push(' ');
        }
        if w.fresh || text != w.text {
            field.rewrite(w.from, to, &text, w.fresh);
        }
        (w.text, w.fresh) = (text, false);
        true
    }

    /// The words stay as they stand.
    pub fn end(&mut self) {
        self.words = None;
    }

    /// The field's text to lay out, unfinished words in `pale`.
    pub fn runs(&self, text: &str, look: Look, pale: u32) -> Vec<Run> {
        let soft = self.words.as_ref().map(|w| {
            let end = w.from + w.text.trim_end().len();
            (w.from + w.firm.min(w.text.trim_end().len()), end)
        });
        let Some((a, b)) = soft.filter(|(a, b)| a < b && text.get(*a..*b).is_some()) else {
            return vec![Run::new(text, look)];
        };
        let mut unsure = look.clone();
        unsure.color = pale;
        let parts = [
            (&text[..a], look.clone()),
            (&text[a..b], unsure),
            (&text[b..], look),
        ];
        parts
            .into_iter()
            .filter(|(t, _)| !t.is_empty())
            .map(|(t, l)| Run::new(t, l))
            .collect()
    }
}

/// The microphone, lit while it listens: the ring around it grows with the
/// voice. `size` is the button's side.
pub fn button<H: Clone>(p: &mut Painter<H>, s: Style, mic: Mic, a: Area, over: bool) {
    let i = s.pt(14.0);
    let (x, y) = (a.x + (a.w - i) / 2.0, a.y + (a.h - i) / 2.0);
    match mic {
        Mic::None => {}
        Mic::Off => {
            if over {
                round(p, a, s.pt(6.0), s.c.fg, 26);
            }
            let color = if over { s.c.fg } else { s.c.dim };
            symbol(p, "mic", "●", x, y, i, color);
        }
        Mic::Busy => {
            round(p, a, a.h / 2.0, s.c.tint, 60);
            symbol(p, "mic.fill", "●", x, y, i, s.c.tint);
        }
        Mic::On(level) => {
            let grow = (s.pt(5.0) * level.clamp(0.0, 1.0)).round();
            if grow > 0.0 {
                let ring = Area::new(a.x - grow, a.y - grow, a.w + 2.0 * grow, a.h + 2.0 * grow);
                round(p, ring, ring.h / 2.0, s.c.tint, 70);
            }
            let fill = if over {
                mix(s.c.tint, s.c.fg, 0.15)
            } else {
                s.c.tint
            };
            round(p, a, a.h / 2.0, fill, 255);
            symbol(p, "mic.fill", "●", x, y, i, s.c.on_tint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{Chat, Choice, Setting};
    use super::super::view::{Effect, View};
    use super::*;
    use crate::config::Theme;
    use crate::engine::layout::Rect;
    use crate::engine::render::{Frame, Renderer};

    fn heard(firm: &str, soft: &str) -> Heard {
        Heard {
            firm: firm.into(),
            soft: soft.into(),
        }
    }

    fn field(text: &str, caret: usize) -> Field {
        let mut f = Field::default();
        f.insert(text);
        f.place(caret, false);
        f
    }

    #[test]
    fn words_come_in_at_the_caret_and_are_replaced() {
        let mut f = field("Please now", 6);
        let mut s = Speech::default();
        s.begin();
        assert!(s.put(&mut f, &heard("", "")));
        assert_eq!(f.text(), "Please now");
        assert!(s.put(&mut f, &heard("", "wreck a")));
        assert_eq!(f.text(), "Please wreck a now");
        assert!(s.put(&mut f, &heard("", "recognize this")));
        assert_eq!(f.text(), "Please recognize this now");
        assert!(s.put(&mut f, &heard("Recognize this.", "And")));
        assert_eq!(f.text(), "Please Recognize this. And now");
        assert_eq!(&f.text()[f.caret()..], " now");
        s.end();
        assert!(!s.put(&mut f, &heard("late", "")));
        f.undo();
        assert_eq!(f.text(), "Please now", "one step");
        f.redo();
        assert_eq!(f.text(), "Please Recognize this. And now");
    }

    #[test]
    fn a_selection_is_spoken_over_and_words_never_touch() {
        let mut f = field("one two three", 4);
        f.place(7, true);
        let mut s = Speech::default();
        s.begin();
        s.put(&mut f, &heard("", "zwei"));
        assert_eq!(f.text(), "one zwei three");
        let mut f = field("ab", 1);
        s.begin();
        s.put(&mut f, &heard("", "x"));
        assert_eq!(f.text(), "a x b");
        s.put(&mut f, &heard("", "xy"));
        assert_eq!(f.text(), "a xy b");
    }

    #[test]
    fn text_somebody_changed_is_left_alone() {
        let mut f = field("", 0);
        let mut s = Speech::default();
        s.begin();
        s.put(&mut f, &heard("", "Привет"));
        f.set("я");
        assert!(!s.put(&mut f, &heard("", "Привет всем")));
        assert_eq!(f.text(), "я");
    }

    #[test]
    fn unfinished_words_are_paler() {
        let look = Look::new(26.0, 1);
        let mut f = field("Скажи: ок", "Скажи:".len());
        let mut s = Speech::default();
        s.begin();
        s.put(&mut f, &heard("Раз.", "два"));
        assert_eq!(f.text(), "Скажи: Раз. два ок");
        let runs = |s: &Speech, f: &Field| -> Vec<(String, u32)> {
            let runs = s.runs(f.text(), look.clone(), 2);
            runs.into_iter().map(|r| (r.text, r.look.color)).collect()
        };
        let want = [("Скажи: Раз.", 1), (" два", 2), (" ок", 1)];
        assert_eq!(runs(&s, &f), want.map(|(t, c)| (t.to_string(), c)));
        s.put(&mut f, &heard("Раз. Два.", ""));
        assert_eq!(runs(&s, &f), [(f.text().to_string(), 1)]);
        f.set("");
        assert_eq!(runs(&s, &f).len(), 1, "an old place breaks nothing");
    }

    /// A chat with a model and permissions, `w` wide; returns the picture.
    fn shot(v: &mut View, w: usize, name: &str, hover: Option<(f64, f64)>) -> Vec<u32> {
        const H: usize = 420;
        let theme = Theme::ringmaster();
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
        let mut buf = vec![0u32; w * H];
        let mut frame = Frame::pixels(&mut buf, w, H);
        let mut p: Painter<()> = Painter {
            clip: None,
            r: &mut r,
            frame: &mut frame,
            c: crate::chrome::Colors::of(&theme),
            hover,
            tick: 0,
            hits: Vec::new(),
            glass: false,
        };
        let setting = |id: &str, label: &str| Setting {
            id: id.into(),
            value: "a".into(),
            choices: vec![Choice {
                id: "a".into(),
                label: label.into(),
                ..Choice::default()
            }],
            ..Setting::default()
        };
        let chat = Chat {
            name: "Claude Code".into(),
            settings: vec![setting("mode", "Ask first"), setting("model", "Opus")],
            ..Chat::default()
        };
        let area = Rect {
            x: 0,
            y: 0,
            w,
            h: H,
        };
        v.draw(&mut p, area, &chat, &theme, true, false, 1_000);
        crate::chrome::tests::snapshot(name, &buf, w, H);
        buf
    }

    #[test]
    fn the_microphone_is_a_button_of_the_composer() {
        let mic = |v: &View, w: usize| {
            let all = (0..w)
                .step_by(4)
                .flat_map(|x| (0..420).step_by(4).map(move |y| (x, y)));
            let mut found: Vec<Rect> = Vec::new();
            for (x, y) in all {
                if let Some(r) = v.dock.mic_at(x as f64, y as f64)
                    && !found.contains(&r)
                {
                    found.push(r);
                }
            }
            found
        };
        let mut v = View::default();
        shot(&mut v, 1300, "dictation_none", None);
        assert!(mic(&v, 1300).is_empty(), "no button where nothing listens");
        v.dock.speech.mic = Mic::Off;
        shot(&mut v, 1300, "dictation_off", None);
        let found = mic(&v, 1300);
        assert_eq!(found.len(), 2, "the button and its arrow");
        assert!(found[0].x + found[0].w <= found[1].x);
        let at = |r: &Rect| ((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64);
        let press = |v: &mut View, r: &Rect| {
            let (x, y) = at(r);
            v.press(x, y, 1, false, &Chat::default())
        };
        assert_eq!(press(&mut v, &found[0]), [Effect::Dictate]);
        assert_eq!(press(&mut v, &found[1]), [Effect::DictationMenu]);
        shot(&mut v, 1300, "dictation_over", Some(at(&found[0])));
        // It listens: firm words, then paler ones.
        v.dock.field.insert("Look at the tests ");
        v.dock.hear_begin();
        assert!(
            v.dock
                .hear(&heard("and tell me why they fail.", "Then fix the"))
        );
        v.dock.speech.mic = Mic::On(0.0);
        let quiet = shot(&mut v, 1300, "dictation_quiet", None);
        v.dock.speech.mic = Mic::On(0.8);
        assert_ne!(shot(&mut v, 1300, "dictation_loud", None), quiet);
        v.dock.speech.mic = Mic::Busy;
        shot(&mut v, 1300, "dictation_busy", None);
        shot(&mut v, 420, "dictation_narrow", None);
        assert_eq!(mic(&v, 420).len(), 2);
    }
}
