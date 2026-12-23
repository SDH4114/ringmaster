//! Dictation: speaking instead of typing. What is heard becomes text on
//! this computer only; nothing is recorded, sent or submitted by itself.
//!
//! This file has no system calls: languages, how partial results become
//! text, when to stop, and when the recognizer gets a new request. The
//! microphone and Apple's Speech framework are in `apple.rs`, behind `Ear`;
//! the window's side is in `dictation_ui.rs`, the text in a chat's composer
//! in `chat/speech.rs`.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
#[path = "apple.rs"]
pub mod system;
#[cfg(not(target_os = "macos"))]
#[path = "none.rs"]
pub mod system;

pub mod bar;

/// `dictation_language` for the language of the computer.
pub const SYSTEM: &str = "system";

/// What the bundle must say before macOS may be asked (scripts/bundle.sh);
/// without these it ends the program that asks.
pub const MICROPHONE_KEY: &str = "NSMicrophoneUsageDescription";
pub const SPEECH_KEY: &str = "NSSpeechRecognitionUsageDescription";

/// Loudness (0..1) from which on somebody is probably speaking.
const LOUD: f32 = 0.35;
/// No sound at all for so long: the microphone is gone or asleep, ms.
const DEAF: u64 = 3_000;
/// A microphone needs a moment to start (Bluetooth ones the longest), ms.
const DEAF_AT_FIRST: u64 = 8_000;
/// Apple ends a request after a minute. A new one begins before that, in a
/// pause between words: from `RENEW` on in any pause, from `RENEW_SOON` on
/// in a short one, at `RENEW_NOW` in any case, ms.
const RENEW: u64 = 25_000;
const RENEW_SOON: u64 = 40_000;
const RENEW_NOW: u64 = 54_000;
/// How long the last words may take after the microphone is off, ms.
const LAST_WORDS: u64 = 2_500;
/// An ended request that never says its last word is done after this, ms.
const OVERDUE: u64 = 8_000;
/// Requests that end this fast without a word aren't tried forever.
const FAST: u64 = 1_500;
const TRIES: u32 = 3;
/// Opening a microphone may itself change it (Bluetooth headsets switch to
/// another format): within this time it is opened again, ms.
const SETTLING: u64 = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Microphone,
    Speech,
}

/// What comes from the system, for the run it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The person answered macOS: allowed, or what they didn't allow.
    Answered(Result<(), Need>),
    /// What request `n` understands so far, all of it.
    Words {
        request: u32,
        text: String,
        /// The recognizer is through with a phrase: its next text may
        /// start behind it instead of repeating it.
        phrase: bool,
        /// Nothing more comes for this request.
        last: bool,
    },
    Failed {
        request: u32,
        why: String,
    },
    /// The sound input is another one now, or works differently.
    Changed,
}

/// The microphone and the recognizer. Requests are numbered; sound goes to
/// the newest one, the ones before it finish what they have.
pub trait Ear {
    fn next(&mut self, request: u32) -> Result<(), String>;
    /// Opens the microphone again after the input changed.
    fn reopen(&mut self) -> Result<(), String>;
    /// The microphone goes off; what was said is still worked out.
    fn hush(&mut self);
    /// Everything ends now.
    fn close(&mut self);
}

// ---- text ----

/// Speech is one line: no line breaks or control characters, which could
/// press Enter in a terminal.
fn clean(text: &str) -> String {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ")
}

fn join(into: &mut String, more: &str) {
    if more.is_empty() {
        return;
    }
    let close = |c: char| matches!(c, '.' | ',' | '!' | '?' | ':' | ';' | ')' | '…' | '%');
    if !into.is_empty() && !more.starts_with(close) {
        into.push(' ');
    }
    into.push_str(more);
}

/// Words to compare: small letters, no punctuation.
fn bare(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            let letters = w.chars().filter(|c| c.is_alphanumeric());
            letters.flat_map(char::to_lowercase).collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn alike(a: &[String], b: &[String]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// Whether `new` starts behind `old` instead of correcting it. Some systems
/// give each phrase a text of its own after a pause, others go on with one
/// long text.
fn starts_anew(old: &str, new: &str, phrase: bool) -> bool {
    let (old, new) = (bare(old), bare(new));
    if old.is_empty() || new.is_empty() {
        return false;
    }
    let same = alike(&old, &new);
    if phrase {
        // The same text again, with what follows it.
        return new.len() < old.len() || same * 2 < old.len();
    }
    // A correction changes some words; it doesn't drop most of them.
    new.len() * 2 <= old.len() && old.len() >= if same == 0 { 3 } else { 4 }
}

/// Whether `new` has all of `old` at its start (nearly word for word).
fn repeats(old: &str, new: &str) -> bool {
    let (old, new) = (bare(old), bare(new));
    old.len() >= 2 && new.len() >= old.len() && alike(&old, &new) * 5 >= old.len() * 4
}

/// `words` as they go between `before` and `after`: a space where words
/// would touch.
pub fn spaces(before: &str, after: &str) -> (bool, bool) {
    let open = |c: char| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '«' | '“' | '/');
    let front = before.chars().next_back().is_some_and(|c| !open(c));
    let back = after.chars().next().is_some_and(char::is_alphanumeric);
    (front, back)
}

/// What was understood so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    /// These words stay.
    pub firm: String,
    /// These may still change.
    pub soft: String,
}

impl Heard {
    pub fn all(&self) -> String {
        let mut all = self.firm.clone();
        join(&mut all, &self.soft);
        all
    }
}

/// One request: phrases it is through with, and the current one.
struct Part {
    request: u32,
    kept: String,
    now: String,
    phrase: bool,
    done: bool,
    since: u64,
    /// When the next one took over.
    ended: Option<u64>,
}

impl Part {
    fn hear(&mut self, text: &str, phrase: bool, last: bool) {
        let text = clean(text);
        // An empty last result takes nothing back.
        if !text.is_empty() {
            if repeats(&self.kept, &text) {
                self.kept.clear();
            } else if starts_anew(&self.now, &text, self.phrase) {
                let old = std::mem::take(&mut self.now);
                join(&mut self.kept, &old);
            }
            self.now = text;
            self.phrase = phrase;
        }
        self.phrase |= phrase;
        self.done |= last;
    }

    fn text(&self) -> String {
        let mut t = self.kept.clone();
        join(&mut t, &self.now);
        t
    }
}

// ---- a dictation ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Listening,
    /// The microphone is off, the last words are being worked out.
    Finishing,
    Over,
}

/// How a dictation behaves.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// Stop after so long without a word, ms; 0 = never.
    pub silence: u64,
    /// Make words firm at every pause (a terminal takes only firm ones).
    pub phrases: bool,
}

pub struct Session {
    rules: Rules,
    parts: Vec<Part>,
    requests: u32,
    state: State,
    began: u64,
    words_at: u64,
    loud_at: u64,
    until: u64,
    reopened: u32,
    fails: u32,
    heard: bool,
    say: Option<String>,
}

impl Session {
    pub fn start(rules: Rules, now: u64, ear: &mut dyn Ear) -> Result<Session, String> {
        let mut s = Session {
            rules,
            parts: Vec::new(),
            requests: 0,
            state: State::Listening,
            began: now,
            words_at: now,
            loud_at: 0,
            until: 0,
            reopened: 0,
            fails: 0,
            heard: false,
            say: None,
        };
        match s.renew(now, ear) {
            Ok(()) => Ok(s),
            Err(e) => {
                ear.close();
                Err(e)
            }
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Something the person should know, once.
    pub fn message(&mut self) -> Option<String> {
        self.say.take()
    }

    pub fn text(&self) -> Heard {
        let mut h = Heard::default();
        let mut parts = self.parts.iter().peekable();
        while let Some(p) = parts.next_if(|p| p.done) {
            join(&mut h.firm, &p.text());
        }
        if let Some(p) = parts.next() {
            join(&mut h.firm, &p.kept);
            h.soft = p.now.clone();
        }
        for p in parts {
            join(&mut h.soft, &p.text());
        }
        h
    }

    /// Takes the words out that nothing can change any more.
    pub fn take_done(&mut self) -> String {
        let n = self.parts.iter().take_while(|p| p.done).count();
        let mut text = String::new();
        for p in self.parts.drain(..n) {
            join(&mut text, &p.text());
        }
        text
    }

    /// The next request, from now on.
    fn renew(&mut self, now: u64, ear: &mut dyn Ear) -> Result<(), String> {
        if let Some(p) = self.parts.last_mut() {
            p.ended.get_or_insert(now);
        }
        self.requests += 1;
        ear.next(self.requests)?;
        self.parts.push(Part {
            request: self.requests,
            kept: String::new(),
            now: String::new(),
            phrase: false,
            done: false,
            since: now,
            ended: None,
        });
        Ok(())
    }

    fn renew_or_stop(&mut self, now: u64, ear: &mut dyn Ear) {
        if let Err(e) = self.renew(now, ear) {
            self.stop(now, Some(e), ear);
        }
    }

    pub fn hear(&mut self, news: News, now: u64, ear: &mut dyn Ear) {
        if self.state == State::Over {
            return;
        }
        match news {
            News::Answered(_) => {}
            News::Words {
                request,
                text,
                phrase,
                last,
            } => {
                let Some(p) = self.parts.iter_mut().find(|p| p.request == request) else {
                    return;
                };
                if p.done {
                    return;
                }
                let before = p.text();
                p.hear(&text, phrase, last);
                if p.text() != before {
                    self.words_at = now;
                    self.fails = 0;
                    self.heard = true;
                }
                if last {
                    self.ended(request, String::new(), now, ear);
                }
            }
            News::Failed { request, why } => {
                let Some(p) = self.parts.iter_mut().find(|p| p.request == request) else {
                    return;
                };
                if !p.done {
                    p.done = true;
                    self.ended(request, why, now, ear);
                }
            }
            News::Changed if self.state == State::Listening => {
                if self.reopened < 2 && now < self.began + SETTLING {
                    self.reopened += 1;
                    if let Err(e) = ear.reopen() {
                        self.stop(now, Some(e), ear);
                    }
                } else {
                    let why = "The microphone changed. Start again to go on";
                    self.stop(now, Some(why.into()), ear);
                }
            }
            News::Changed => {}
        }
        self.finished(now, ear);
    }

    /// A request is through by itself: another one goes on.
    fn ended(&mut self, request: u32, why: String, now: u64, ear: &mut dyn Ear) {
        if self.state != State::Listening || request != self.requests {
            return;
        }
        let fast = self
            .parts
            .iter()
            .find(|p| p.request == request)
            .is_some_and(|p| now < p.since + FAST && p.text().is_empty());
        self.fails = if fast { self.fails + 1 } else { 0 };
        if self.fails >= TRIES {
            let why = match why.is_empty() {
                true => "Speech recognition ended by itself".to_string(),
                false => why,
            };
            self.stop(now, Some(why), ear);
        } else {
            self.renew_or_stop(now, ear);
        }
    }

    /// Time passes: `level` is how loud it is, `sound_at` when the last
    /// sound (even silence) came from the microphone, 0 = never.
    pub fn tick(&mut self, now: u64, level: f32, sound_at: u64, ear: &mut dyn Ear) {
        for p in &mut self.parts {
            // Its last word never came.
            p.done |= p.ended.is_some_and(|t| now >= t + OVERDUE);
        }
        if self.state == State::Listening {
            self.listen(now, level, sound_at, ear);
        }
        self.finished(now, ear);
    }

    fn listen(&mut self, now: u64, level: f32, sound_at: u64, ear: &mut dyn Ear) {
        if level >= LOUD {
            self.loud_at = now;
        }
        let deaf = match sound_at {
            0 => now >= self.began + DEAF_AT_FIRST,
            t => now >= t.max(self.began) + DEAF,
        };
        if deaf {
            let why = "No sound comes from the microphone any more";
            return self.stop(now, Some(why.into()), ear);
        }
        let silence = self.rules.silence;
        if silence > 0 {
            // The recognizer may need longer than the person pauses, so a
            // voice counts too; noise alone doesn't keep it going forever.
            let voice = self.loud_at.min(self.words_at + silence);
            if now >= self.words_at.max(voice) + silence {
                let why = "Nothing was heard. Is the right microphone chosen in System Settings?";
                let say = (!self.heard).then(|| why.to_string());
                return self.stop(now, say, ear);
            }
        }
        let Some(p) = self.parts.last() else { return };
        let words = !p.text().is_empty();
        let age = now.saturating_sub(p.since);
        let idle = now.saturating_sub(self.words_at);
        let quiet = now.saturating_sub(self.loud_at);
        let pause = words
            && (self.rules.phrases && idle >= 900 && quiet >= 500
                || age >= RENEW && idle >= 700 && quiet >= 400
                || age >= RENEW_SOON && quiet >= 200);
        if pause || age >= RENEW_NOW {
            self.renew_or_stop(now, ear);
        }
    }

    fn stop(&mut self, now: u64, say: Option<String>, ear: &mut dyn Ear) {
        if self.state == State::Listening {
            ear.hush();
            self.state = State::Finishing;
            self.until = now + LAST_WORDS;
            self.say = say;
        }
    }

    fn finished(&mut self, now: u64, ear: &mut dyn Ear) {
        let done = self.parts.iter().all(|p| p.done);
        if self.state == State::Finishing && (done || now >= self.until) {
            self.settle(ear);
        }
    }

    /// The person is done speaking.
    pub fn finish(&mut self, now: u64, ear: &mut dyn Ear) {
        self.stop(now, None, ear);
        self.finished(now, ear);
    }

    /// Ends it this moment: the words stay as they are shown.
    pub fn settle(&mut self, ear: &mut dyn Ear) {
        if self.state != State::Over {
            ear.close();
            self.state = State::Over;
            for p in &mut self.parts {
                p.done = true;
            }
        }
    }
}

// ---- loudness ----

/// How loud samples are, 0..1: from a quiet room to somebody speaking close
/// to the microphone.
pub fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    let db = 10.0 * (sum / samples.len() as f32).max(1e-12).log10();
    ((db + 55.0) / 45.0).clamp(0.0, 1.0)
}

// ---- languages ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    /// "ru-RU"
    pub code: String,
    /// "Russian (Russia)"
    pub name: String,
}

fn dashed(code: &str) -> String {
    // "en_US@rg=dezzzz" is "en-US".
    code.split('@').next().unwrap_or(code).replace('_', "-")
}

/// "ru" of "ru-RU".
pub fn tongue(code: &str) -> String {
    dashed(code)
        .split('-')
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// The language the recognizer knows for `wanted`: exactly that, else the
/// same language of the usual country, else of any.
pub fn pick_language(wanted: &str, known: &[String]) -> Option<String> {
    let want = dashed(wanted);
    let mut same: Vec<String> = known
        .iter()
        .map(|k| dashed(k))
        .filter(|k| tongue(k) == tongue(&want))
        .collect();
    same.sort();
    if let Some(k) = same.iter().find(|k| k.eq_ignore_ascii_case(&want)) {
        return Some(k.clone());
    }
    let lang = tongue(&want);
    let country = match lang.as_str() {
        "en" => "US",
        "zh" => "CN",
        "pt" => "BR",
        "ja" => "JP",
        "ko" => "KR",
        "uk" => "UA",
        "da" => "DK",
        "sv" => "SE",
        "cs" => "CZ",
        "el" => "GR",
        "he" => "IL",
        "ar" => "SA",
        l => l,
    };
    let usual = format!("{lang}-{country}");
    let at = same.iter().position(|k| k.eq_ignore_ascii_case(&usual));
    same.get(at.unwrap_or(0)).cloned()
}

/// `languages` for a menu: the person's own languages first, then by name.
pub fn sorted(mut languages: Vec<Language>, own: &[String]) -> Vec<Language> {
    let rank = |l: &Language| {
        let at = own.iter().position(|o| tongue(o) == tongue(&l.code));
        let exact = own.iter().any(|o| dashed(o).eq_ignore_ascii_case(&l.code));
        (at.unwrap_or(own.len()), !exact)
    };
    languages.sort_by_cached_key(|l| (rank(l), l.name.clone()));
    languages.dedup_by(|a, b| a.code == b.code);
    languages
}

// ---- before macOS is asked ----

/// Whether macOS may be asked for the microphone: it ends a program that
/// asks without saying why in its bundle. A program started by another
/// one (`parent` isn't launchd) is judged by that one's bundle.
pub fn may_ask(app: bool, says_why: bool, parent: i32) -> Result<(), &'static str> {
    match (app, says_why, parent) {
        (false, ..) => Err("It needs Ringmaster.app: macOS gives the microphone only to apps"),
        (_, false, _) => Err("This Ringmaster.app was built without it. Build it again"),
        (.., 1) => Ok(()),
        _ => Err("Open Ringmaster from the Dock or the Finder, not from another program"),
    }
}

#[cfg(test)]
mod tests;
