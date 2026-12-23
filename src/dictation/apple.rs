//! The microphone (AVAudioEngine) and Apple's speech recognition, only with
//! a model on this computer: `requiresOnDeviceRecognition` is honored only
//! where `supportsOnDeviceRecognition` is true, so nothing starts without
//! both. Sound goes from the microphone's buffers into the recognizer and
//! nowhere else.
//!
//! AVAudioEngine raises exceptions, which end the program, for an input
//! without channels, a wrong format and a second tap: the input is looked at
//! first, the tap takes the input's own format, and every opening makes a
//! new engine.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, msg_send, sel};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioPCMBuffer, AVAudioTime,
};
use objc2_foundation::{
    NSBundle, NSError, NSLocale, NSNotification, NSNotificationCenter, NSString,
};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
    SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus as Speech,
};

use super::{Ear, Language, MICROPHONE_KEY, Need, News, SPEECH_KEY};

pub const AVAILABLE: bool = true;

/// System Settings > Keyboard, where Dictation and its languages are.
pub const LANGUAGES_PAGE: &str =
    "x-apple.systempreferences:com.apple.Keyboard-Settings.extension?Dictation";

/// Frames of sound a buffer should have (the system rounds it).
const BUFFER: u32 = 4096;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: Option<&'static NSString>;
}

pub enum Trouble {
    /// No model for this language (its name) on this computer.
    NoModel(String),
    Other(String),
}

type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// The request the sound goes to now.
struct Live(Retained<SFSpeechAudioBufferRecognitionRequest>);

// SAFETY: requests are made to be fed from the audio thread (Apple's own
// sample does that); the mutex around it lets one thread in at a time.
unsafe impl Send for Live {}

/// What the audio thread and the window share.
struct Shared {
    live: Mutex<Option<Live>>,
    level: AtomicU32,
    sound_at: AtomicU64,
}

impl Shared {
    fn live(&self) -> MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Input {
    engine: Retained<AVAudioEngine>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Input {
    fn open(shared: &Arc<Shared>, tell: &Tell) -> Result<Input, String> {
        const NONE: &str = "No microphone was found";
        if !has_microphone() {
            return Err(NONE.into());
        }
        // SAFETY: plain calls on objects made here, on the main thread. The
        // tap block and the observer own what they use (`Shared`, `Tell`:
        // Send + Sync), and the engine copies the blocks.
        unsafe {
            let engine = AVAudioEngine::new();
            let node = engine.inputNode();
            let format = node.inputFormatForBus(0);
            if format.sampleRate() <= 0.0 || format.channelCount() == 0 {
                return Err(NONE.into());
            }
            let to = shared.clone();
            let tap = RcBlock::new(
                move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
                    take_sound(&to, buffer.as_ref());
                },
            );
            node.installTapOnBus_bufferSize_format_block(0, BUFFER, None, RcBlock::as_ptr(&tap));
            engine.prepare();
            if let Err(e) = engine.startAndReturnError() {
                node.removeTapOnBus(0);
                return Err(e.localizedDescription().to_string());
            }
            let tell = tell.clone();
            let changed = RcBlock::new(move |_: NonNull<NSNotification>| tell(News::Changed));
            let observer = NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(AVAudioEngineConfigurationChangeNotification),
                    Some(&engine),
                    None,
                    &changed,
                );
            Ok(Input { engine, observer })
        }
    }
}

impl Drop for Input {
    /// Never inside the change notification (the engine would deadlock):
    /// that only sends `News`.
    fn drop(&mut self) {
        // SAFETY: the observer and the tap were made in `open`.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self.observer.as_ref());
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
    }
}

/// On the audio thread.
fn take_sound(to: &Shared, buffer: &AVAudioPCMBuffer) {
    // SAFETY: a valid buffer for the time of the call; its float data, if
    // it has any, holds frameLength samples `stride` apart.
    let level = unsafe {
        let data = buffer.floatChannelData();
        let n = buffer.frameLength() as usize * buffer.stride();
        match data.is_null() || n == 0 {
            true => 0.0,
            false => super::loudness(std::slice::from_raw_parts((*data).as_ptr(), n)),
        }
    };
    // It falls slower than it rises, so a word is one swell.
    let was = f32::from_bits(to.level.load(Ordering::Relaxed));
    let level = level.max(was * 0.7);
    to.level.store(level.to_bits(), Ordering::Relaxed);
    to.sound_at
        .store(crate::chat::host::now_ms(), Ordering::Relaxed);
    if let Some(live) = &*to.live() {
        // SAFETY: the request takes no sound after `endAudio`, which is only
        // called once it is out of the mutex.
        unsafe { live.0.appendAudioPCMBuffer(buffer) };
    }
}

pub struct Microphone {
    recognizer: Retained<SFSpeechRecognizer>,
    shared: Arc<Shared>,
    tell: Tell,
    input: Option<Input>,
    tasks: Vec<Retained<SFSpeechRecognitionTask>>,
}

impl Microphone {
    /// Turns the microphone on; only after `ready` and `allowed` said yes.
    pub fn open(
        language: &str,
        tell: impl Fn(News) + Send + Sync + 'static,
    ) -> Result<Microphone, Trouble> {
        let recognizer = recognizer(language).ok_or_else(|| Trouble::NoModel(name(language)))?;
        // SAFETY: a getter.
        if !unsafe { recognizer.isAvailable() } {
            let why = "Speech recognition is off. Turn on Dictation in System Settings > Keyboard";
            return Err(Trouble::Other(why.into()));
        }
        let shared = Arc::new(Shared {
            live: Mutex::new(None),
            level: AtomicU32::new(0),
            sound_at: AtomicU64::new(0),
        });
        let tell: Tell = Arc::new(tell);
        let input = Input::open(&shared, &tell).map_err(Trouble::Other)?;
        Ok(Microphone {
            recognizer,
            shared,
            tell,
            input: Some(input),
            tasks: Vec::new(),
        })
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }

    /// When the last sound came, ms of the clock; 0 = none yet.
    pub fn sound_at(&self) -> u64 {
        self.shared.sound_at.load(Ordering::Relaxed)
    }

    fn give(&self, request: Option<Live>) {
        let old = std::mem::replace(&mut *self.shared.live(), request);
        if let Some(old) = old {
            // SAFETY: nobody feeds it any more.
            unsafe { old.0.endAudio() };
        }
    }
}

impl Ear for Microphone {
    fn next(&mut self, n: u32) -> Result<(), String> {
        let tell = self.tell.clone();
        // On the main queue, the recognizer's default.
        let heard = move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            // SAFETY: each is null or valid for the time of the call.
            let (result, error) = unsafe { (result.as_ref(), error.as_ref()) };
            if let Some(r) = result {
                // SAFETY: getters; the metadata exists since macOS 11, the
                // oldest system Ringmaster.app starts on.
                let news = unsafe {
                    News::Words {
                        request: n,
                        text: r.bestTranscription().formattedString().to_string(),
                        phrase: r.speechRecognitionMetadata().is_some(),
                        last: r.isFinal(),
                    }
                };
                tell(news);
            }
            if let Some(e) = error {
                let why = e.localizedDescription().to_string();
                tell(News::Failed { request: n, why });
            }
        };
        // SAFETY: plain calls on objects made here; the task copies the
        // block, which owns what it uses.
        let request = unsafe {
            let request = SFSpeechAudioBufferRecognitionRequest::new();
            request.setShouldReportPartialResults(true);
            request.setRequiresOnDeviceRecognition(true);
            // macOS 13.
            if request.respondsToSelector(sel!(setAddsPunctuation:)) {
                request.setAddsPunctuation(true);
            }
            let block = RcBlock::new(heard);
            let task = self
                .recognizer
                .recognitionTaskWithRequest_resultHandler(&request, &block);
            self.tasks.push(task);
            request
        };
        self.give(Some(Live(request)));
        Ok(())
    }

    fn reopen(&mut self) -> Result<(), String> {
        self.input = None;
        self.input = Some(Input::open(&self.shared, &self.tell)?);
        Ok(())
    }

    fn hush(&mut self) {
        self.input = None;
        self.shared.level.store(0, Ordering::Relaxed);
        self.give(None);
    }

    fn close(&mut self) {
        self.hush();
        for t in self.tasks.drain(..) {
            // SAFETY: it does nothing to a task that is over.
            unsafe { t.cancel() };
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.close();
    }
}

/// The recognizer of a language, if it works on this computer.
fn recognizer(code: &str) -> Option<Retained<SFSpeechRecognizer>> {
    // SAFETY: plain calls; making one asks for no permission.
    unsafe {
        let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(code));
        let r = SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale)?;
        // For a language it doesn't know it silently takes the keyboard's.
        let same = super::tongue(&r.locale().localeIdentifier().to_string()) == super::tongue(code);
        (same && r.supportsOnDeviceRecognition()).then_some(r)
    }
}

/// "Russian (Russia)" of "ru-RU".
pub fn name(code: &str) -> String {
    let english = NSLocale::localeWithLocaleIdentifier(&NSString::from_str("en_US"));
    english
        .localizedStringForLocaleIdentifier(&NSString::from_str(code))
        .to_string()
}

/// The codes of all languages Apple's recognizer has, here or on a server.
pub fn known() -> Vec<String> {
    // SAFETY: a class method that returns a set.
    let all = unsafe { SFSpeechRecognizer::supportedLocales() };
    all.iter()
        .map(|l| l.localeIdentifier().to_string().replace('_', "-"))
        .collect()
}

/// The languages that work on this computer. It asks for each of them: not
/// for the main thread.
pub fn languages() -> Vec<Language> {
    let mut list = Vec::new();
    for code in known() {
        let here = objc2::rc::autoreleasepool(|_| recognizer(&code).is_some());
        if here {
            let name = name(&code);
            list.push(Language { code, name });
        }
    }
    super::sorted(list, &own_languages())
}

/// The person's languages in the order of System Settings.
pub fn own_languages() -> Vec<String> {
    let all = NSLocale::preferredLanguages();
    all.iter().map(|l| l.to_string()).collect()
}

// ---- permissions ----

fn capture() -> Option<(&'static AnyClass, &'static NSString)> {
    // SAFETY: a constant of the framework linked above.
    let audio = unsafe { AVMediaTypeAudio }?;
    Some((AnyClass::get(c"AVCaptureDevice")?, audio))
}

fn has_microphone() -> bool {
    let Some((class, audio)) = capture() else {
        return false;
    };
    // SAFETY: a class method that returns a device or nil.
    let device: Option<Retained<AnyObject>> =
        unsafe { msg_send![class, defaultDeviceWithMediaType: audio] };
    device.is_some()
}

/// Whether macOS may be asked at all: see `super::may_ask`.
pub fn ready() -> Result<(), &'static str> {
    let bundle = NSBundle::mainBundle();
    let says = |key: &str| {
        let why = bundle.objectForInfoDictionaryKey(&NSString::from_str(key));
        why.and_then(|w| w.downcast::<NSString>().ok())
            .is_some_and(|w| !w.is_empty())
    };
    let says_why = says(MICROPHONE_KEY) && says(SPEECH_KEY);
    // SAFETY: getppid can't fail.
    let parent = unsafe { libc::getppid() };
    super::may_ask(bundle.bundleIdentifier().is_some(), says_why, parent)
}

/// What the person decided; None: not asked yet. Asks nothing itself.
pub fn allowed() -> Option<Result<(), Need>> {
    let (class, audio) = capture()?;
    // AVAuthorizationStatus: 0 not determined, 1 restricted, 2 denied, 3
    // authorized.
    // SAFETY: a class method that takes a media type and returns NSInteger.
    let microphone: isize = unsafe { msg_send![class, authorizationStatusForMediaType: audio] };
    // SAFETY: a class method.
    let speech = unsafe { SFSpeechRecognizer::authorizationStatus() };
    match (microphone, speech) {
        (1 | 2, _) => Some(Err(Need::Microphone)),
        (_, Speech::Denied | Speech::Restricted) => Some(Err(Need::Speech)),
        (3, Speech::Authorized) => Some(Ok(())),
        _ => None,
    }
}

/// Asks for the microphone, then for speech recognition. Only after `ready`
/// said yes: macOS ends a program that asks without saying why. `done` runs
/// on some thread.
pub fn ask(done: impl Fn(Result<(), Need>) + Clone + Send + Sync + 'static) {
    let Some((class, audio)) = capture() else {
        return done(Err(Need::Microphone));
    };
    let then = RcBlock::new(move |yes: Bool| {
        if !yes.as_bool() {
            return done(Err(Need::Microphone));
        }
        let done = done.clone();
        let answer = RcBlock::new(move |s: Speech| {
            done(match s {
                Speech::Authorized => Ok(()),
                _ => Err(Need::Speech),
            });
        });
        // SAFETY: the block is copied and owns what it uses.
        unsafe { SFSpeechRecognizer::requestAuthorization(&answer) };
    });
    // SAFETY: takes a media type and a block with one BOOL, which it copies.
    unsafe {
        let _: () = msg_send![class, requestAccessForMediaType: audio, completionHandler: &*then];
    }
}

/// Where System Settings lets the person change their mind.
pub fn permission_page(need: Need) -> &'static str {
    match need {
        Need::Microphone => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        }
        Need::Speech => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_SpeechRecognition"
        }
    }
}
