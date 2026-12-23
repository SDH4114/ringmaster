use super::*;

/// Stands in for the microphone and the recognizer.
#[derive(Default)]
struct Fake {
    requests: Vec<u32>,
    reopened: u32,
    hushed: bool,
    closed: bool,
    broken: bool,
}

impl Ear for Fake {
    fn next(&mut self, request: u32) -> Result<(), String> {
        if self.broken {
            return Err("No microphone".into());
        }
        self.requests.push(request);
        Ok(())
    }

    fn reopen(&mut self) -> Result<(), String> {
        self.reopened += 1;
        Ok(())
    }

    fn hush(&mut self) {
        self.hushed = true;
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

const T: u64 = 1_000_000;
const CHAT: Rules = Rules {
    silence: 5_000,
    phrases: false,
};

fn start(rules: Rules) -> (Session, Fake) {
    let mut ear = Fake::default();
    let s = Session::start(rules, T, &mut ear).unwrap();
    assert_eq!(ear.requests, [1]);
    (s, ear)
}

fn words(request: u32, text: &str) -> News {
    News::Words {
        request,
        text: text.into(),
        phrase: false,
        last: false,
    }
}

fn phrase(request: u32, text: &str) -> News {
    News::Words {
        request,
        text: text.into(),
        phrase: true,
        last: false,
    }
}

fn last(request: u32, text: &str) -> News {
    News::Words {
        request,
        text: text.into(),
        phrase: false,
        last: true,
    }
}

fn heard(firm: &str, soft: &str) -> Heard {
    Heard {
        firm: firm.into(),
        soft: soft.into(),
    }
}

#[test]
fn unfinished_words_are_replaced_until_they_are_firm() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(words(1, "wreck a nice"), T + 100, &mut ear);
    assert_eq!(s.text(), heard("", "wreck a nice"));
    s.hear(words(1, "recognize speech"), T + 200, &mut ear);
    assert_eq!(s.text(), heard("", "recognize speech"));
    s.finish(T + 300, &mut ear);
    assert!(ear.hushed && !ear.closed, "the last words are still coming");
    assert_eq!(s.state(), State::Finishing);
    s.hear(last(1, "Recognize speech."), T + 600, &mut ear);
    assert_eq!(s.text(), heard("Recognize speech.", ""));
    assert_eq!(s.state(), State::Over);
    assert!(ear.closed);
    assert_eq!(s.message(), None);
    // What comes after the end changes nothing.
    s.hear(words(1, "x"), T + 700, &mut ear);
    assert_eq!(s.text().all(), "Recognize speech.");
}

#[test]
fn a_phrase_with_a_text_of_its_own_goes_behind_the_one_before() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(phrase(1, "Открой файл настроек"), T, &mut ear);
    s.hear(words(1, "И"), T, &mut ear);
    s.hear(words(1, "И найди тему"), T, &mut ear);
    assert_eq!(s.text(), heard("Открой файл настроек", "И найди тему"));
    // Without the mark, too: nobody takes back that much.
    s.hear(words(1, "Now"), T, &mut ear);
    s.hear(words(1, "Now run all the tests"), T, &mut ear);
    s.hear(words(1, "And"), T, &mut ear);
    s.hear(last(1, "And commit"), T, &mut ear);
    let all = "Открой файл настроек И найди тему Now run all the tests And commit";
    assert_eq!(s.text().all(), all);
}

#[test]
fn a_text_that_goes_on_is_not_doubled() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(phrase(1, "Open the settings"), T, &mut ear);
    s.hear(words(1, "Open the settings and find"), T, &mut ear);
    assert_eq!(s.text(), heard("", "Open the settings and find"));
    // Phrases apart first, then the last result has all of it.
    let (mut s, mut ear) = start(CHAT);
    s.hear(phrase(1, "Open the settings."), T, &mut ear);
    s.hear(words(1, "And find"), T, &mut ear);
    s.hear(last(1, "Open the settings and find the theme"), T, &mut ear);
    assert_eq!(s.text().all(), "Open the settings and find the theme");
}

#[test]
fn an_empty_last_result_keeps_the_words() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(words(1, "hello there"), T, &mut ear);
    s.finish(T, &mut ear);
    s.hear(last(1, ""), T, &mut ear);
    assert_eq!(s.text(), heard("hello there", ""));
}

#[test]
fn line_breaks_never_come_out() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(last(1, "rm\r\n -rf\u{3} \n"), T, &mut ear);
    assert_eq!(s.take_done(), "rm -rf");
}

#[test]
fn a_long_dictation_goes_over_several_requests_in_a_pause() {
    let (mut s, mut ear) = start(Rules { silence: 0, ..CHAT });
    let mut t = T;
    // Somebody speaks without a stop.
    while t < T + 30_000 {
        s.hear(words(1, &format!("word {t}")), t, &mut ear);
        s.tick(t, 0.8, t, &mut ear);
        t += 100;
    }
    assert_eq!(ear.requests, [1], "not in the middle of a word");
    let before = s.text().all();
    for _ in 0..12 {
        s.tick(t, 0.0, t, &mut ear);
        t += 100;
    }
    assert_eq!(ear.requests, [1, 2]);
    // The new one hears already while the old one finishes.
    s.hear(words(2, "second"), t, &mut ear);
    assert_eq!(s.text().all(), format!("{before} second"));
    s.hear(last(1, "first part."), t, &mut ear);
    assert_eq!(s.text(), heard("first part.", "second"));
    // Its end starts no third one.
    assert_eq!(ear.requests, [1, 2]);
}

#[test]
fn no_request_gets_older_than_apple_allows() {
    let (mut s, mut ear) = start(CHAT);
    let mut t = T;
    while t < T + 170_000 {
        s.hear(
            words(ear.requests.len() as u32, &format!("w{t}")),
            t,
            &mut ear,
        );
        s.tick(t, 1.0, t, &mut ear);
        t += 100;
    }
    assert_eq!(ear.requests, [1, 2, 3, 4]);
    assert_eq!(s.state(), State::Listening);
}

#[test]
fn a_request_that_ends_by_itself_is_followed_by_another() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(words(1, "one"), T + 100, &mut ear);
    s.hear(last(1, "One"), T + 3_000, &mut ear);
    assert_eq!(ear.requests, [1, 2]);
    s.hear(words(2, "two"), T + 3_100, &mut ear);
    let why = "no speech".to_string();
    s.hear(News::Failed { request: 2, why }, T + 4_000, &mut ear);
    assert_eq!(ear.requests, [1, 2, 3]);
    assert_eq!(s.text(), heard("One two", ""), "what was heard stays");
}

#[test]
fn a_recognizer_that_only_fails_is_given_up() {
    let (mut s, mut ear) = start(CHAT);
    for request in 1..=3 {
        let why = "Siri and Dictation are disabled".to_string();
        s.hear(News::Failed { request, why }, T + 50, &mut ear);
    }
    assert_eq!(ear.requests, [1, 2, 3]);
    assert_eq!(s.state(), State::Over);
    let why = s.message();
    assert_eq!(why.as_deref(), Some("Siri and Dictation are disabled"));
}

#[test]
fn silence_ends_it() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(words(1, "that is all"), T + 1_000, &mut ear);
    s.tick(T + 5_900, 0.0, T + 5_900, &mut ear);
    assert_eq!(s.state(), State::Listening);
    s.tick(T + 6_000, 0.0, T + 6_000, &mut ear);
    assert_eq!(s.state(), State::Finishing);
    // The recognizer never answers: what was shown stays.
    s.tick(T + 9_000, 0.0, 0, &mut ear);
    assert_eq!(s.state(), State::Over);
    assert_eq!(s.text(), heard("that is all", ""));
    assert_eq!(s.message(), None);
}

#[test]
fn a_voice_puts_the_silence_off_but_noise_does_not_forever() {
    let (mut s, mut ear) = start(CHAT);
    let mut t = T;
    while s.state() == State::Listening && t < T + 60_000 {
        s.tick(t, 0.9, t, &mut ear);
        t += 100;
    }
    assert!((T + 9_900..=T + 10_200).contains(&t), "{}", t - T);
    assert!(s.message().unwrap().starts_with("Nothing was heard"));
}

#[test]
fn zero_means_it_listens_on() {
    let (mut s, mut ear) = start(Rules { silence: 0, ..CHAT });
    for t in (T..T + 600_000).step_by(500) {
        s.tick(t, 0.0, t, &mut ear);
    }
    assert_eq!(s.state(), State::Listening);
}

#[test]
fn a_microphone_that_falls_silent_ends_it() {
    let (mut s, mut ear) = start(CHAT);
    s.tick(T + 4_000, 0.0, 0, &mut ear);
    assert_eq!(s.state(), State::Listening, "it may need a moment");
    s.hear(words(1, "half a"), T + 4_000, &mut ear);
    // The computer slept.
    s.tick(T + 900_000, 0.0, T + 4_100, &mut ear);
    assert!(ear.hushed);
    assert!(s.message().unwrap().contains("microphone"));
    assert_eq!(s.text().all(), "half a");
}

#[test]
fn another_microphone_ends_it_unless_it_just_opened() {
    let (mut s, mut ear) = start(CHAT);
    s.hear(News::Changed, T + 500, &mut ear);
    assert_eq!((ear.reopened, s.state()), (1, State::Listening));
    s.hear(words(1, "so far"), T + 6_000, &mut ear);
    s.hear(News::Changed, T + 7_000, &mut ear);
    assert_eq!((ear.reopened, s.state()), (1, State::Finishing));
    assert!(s.message().unwrap().contains("changed"));
    assert_eq!(s.text().all(), "so far");
}

#[test]
fn no_microphone_is_an_error_at_the_start() {
    let mut ear = Fake {
        broken: true,
        ..Fake::default()
    };
    assert!(Session::start(CHAT, T, &mut ear).is_err());
    assert!(ear.closed);
}

#[test]
fn a_terminal_gets_phrases_as_they_become_firm() {
    let (mut s, mut ear) = start(Rules {
        phrases: true,
        ..CHAT
    });
    s.hear(words(1, "git status"), T + 1_000, &mut ear);
    s.tick(T + 1_500, 0.0, T + 1_500, &mut ear);
    assert_eq!(ear.requests, [1]);
    s.tick(T + 2_000, 0.0, T + 2_000, &mut ear);
    assert_eq!(ear.requests, [1, 2], "a pause");
    assert_eq!(s.take_done(), "", "not firm yet");
    s.hear(words(2, "and"), T + 2_100, &mut ear);
    s.hear(last(1, "git status"), T + 2_200, &mut ear);
    assert_eq!(s.take_done(), "git status");
    assert_eq!(s.take_done(), "", "once");
    assert_eq!(s.text(), heard("", "and"));
    // Typing ends it: what is shown comes at once.
    s.settle(&mut ear);
    assert_eq!(s.take_done(), "and");
}

#[test]
fn a_request_without_an_end_blocks_nothing() {
    let (mut s, mut ear) = start(Rules {
        phrases: true,
        ..CHAT
    });
    s.hear(words(1, "one"), T, &mut ear);
    s.tick(T + 1_000, 0.0, T + 1_000, &mut ear);
    s.hear(words(2, "two"), T + 8_000, &mut ear);
    s.tick(T + 9_100, 0.5, T + 9_100, &mut ear);
    assert_eq!(s.take_done(), "one");
}

#[test]
fn words_get_the_spaces_they_need() {
    assert_eq!(spaces("", ""), (false, false));
    assert_eq!(spaces("fix", " now"), (true, false));
    assert_eq!(spaces("fix ", "now"), (false, true));
    assert_eq!(spaces("(", ")"), (false, false));
    assert_eq!(spaces("done.", ""), (true, false));
    let mut t = "Hi".to_string();
    join(&mut t, ", you");
    join(&mut t, "there");
    assert_eq!(t, "Hi, you there");
}

#[test]
fn languages_are_found_by_country_or_without() {
    let known: Vec<String> = ["en-AU", "en-US", "ru_RU", "de-DE", "pt-BR", "pt-PT"]
        .map(String::from)
        .to_vec();
    let pick = |w: &str| pick_language(w, &known);
    assert_eq!(pick("en-AU").as_deref(), Some("en-AU"));
    assert_eq!(pick("en_DE@rg=dezzzz").as_deref(), Some("en-US"));
    assert_eq!(pick("ru").as_deref(), Some("ru-RU"));
    assert_eq!(pick("ru-DE").as_deref(), Some("ru-RU"));
    assert_eq!(pick("pt-AO").as_deref(), Some("pt-BR"));
    assert_eq!(pick("de-CH").as_deref(), Some("de-DE"));
    assert_eq!(pick("fi-FI"), None);
    assert_eq!(pick(""), None);
}

#[test]
fn own_languages_come_first() {
    let l = |code: &str, name: &str| Language {
        code: code.into(),
        name: name.into(),
    };
    let all = vec![
        l("en-AU", "English (Australia)"),
        l("de-DE", "German"),
        l("ru-RU", "Russian"),
        l("en-US", "English (United States)"),
    ];
    let own = ["ru-RU".to_string(), "en-US".to_string()];
    let sorted = sorted(all, &own);
    let codes: Vec<&str> = sorted.iter().map(|l| l.code.as_str()).collect();
    assert_eq!(codes, ["ru-RU", "en-US", "en-AU", "de-DE"]);
}

#[test]
fn macos_is_asked_only_when_that_is_safe() {
    assert!(may_ask(true, true, 1).is_ok());
    assert!(may_ask(false, true, 1).is_err());
    assert!(may_ask(true, false, 1).is_err());
    assert!(may_ask(true, true, 4711).is_err());
    // Tests aren't the app: nothing here may ask.
    assert!(system::ready().is_err());
}

#[test]
fn the_bundle_says_why() {
    let script = include_str!("../../scripts/bundle.sh");
    for key in [MICROPHONE_KEY, SPEECH_KEY] {
        assert!(
            script.contains(&format!("<key>{key}</key><string>")),
            "{key}"
        );
    }
}

#[test]
fn loudness_goes_from_quiet_to_a_voice() {
    assert_eq!(loudness(&[]), 0.0);
    assert_eq!(loudness(&[0.0; 64]), 0.0);
    let room = loudness(&[0.001; 64]);
    let voice = loudness(&[0.1; 64]);
    assert!(room < LOUD && voice > LOUD, "{room} {voice}");
    assert_eq!(loudness(&[1.0; 64]), 1.0);
}

#[test]
fn the_bar_over_a_terminal_shows_the_newest_words_and_its_buttons() {
    use super::bar::{Hit, View, draw};
    use crate::chrome::{Colors, Painter};
    use crate::engine::layout::Rect;
    use crate::engine::render::{Frame, Renderer};
    let theme = crate::config::Theme::ringmaster();
    let shot = |w: usize, name: &str, heard: Heard, on: bool| {
        let h = 200;
        let mut r = Renderer::new("JetBrains Mono", 14.0, 0.0, 2.0).expect("font");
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
        let pane = Rect { x: 0, y: 0, w, h };
        p.fill(pane, theme.background);
        let v = View {
            heard: &heard,
            language: "Russian",
            level: 0.6,
            on,
        };
        let bar = draw(&mut p, pane, &v, &|h| h);
        assert!(bar.x + bar.w <= w && bar.y + bar.h <= h);
        for (r, _) in &p.hits {
            assert!(r.x >= bar.x && r.x + r.w <= bar.x + bar.w, "{r:?} {bar:?}");
        }
        let hits: Vec<Hit> = p.hits.iter().map(|h| h.1).collect();
        crate::chrome::tests::snapshot(name, &buf, w, h);
        hits
    };
    let all = [Hit::Bar, Hit::Stop, Hit::Language];
    assert_eq!(
        shot(1400, "dictation_bar_empty", Heard::default(), true),
        all
    );
    let long = "покажи мне все файлы, которые изменились за последнюю неделю в этой папке,";
    let words = heard(long, "и отсортируй их");
    assert_eq!(shot(1400, "dictation_bar_words", words.clone(), true), all);
    assert_eq!(
        shot(420, "dictation_bar_narrow", words.clone(), true),
        all[..2]
    );
    shot(1400, "dictation_bar_last", words, false);
}
