//! No dictation here: Linux has no speech recognition of its own. The same
//! names as `apple.rs`; the button isn't shown.

use super::{Ear, Language, Need, News};

pub const AVAILABLE: bool = false;

pub enum Trouble {
    NoModel(String),
    Other(String),
}

pub struct Microphone;

impl Microphone {
    pub fn open(
        _language: &str,
        _tell: impl Fn(News) + Send + Sync + 'static,
    ) -> Result<Microphone, Trouble> {
        Err(Trouble::Other(
            "There is no dictation on this system".into(),
        ))
    }

    pub fn level(&self) -> f32 {
        0.0
    }

    pub fn sound_at(&self) -> u64 {
        0
    }
}

impl Ear for Microphone {
    fn next(&mut self, _request: u32) -> Result<(), String> {
        Ok(())
    }

    fn reopen(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn hush(&mut self) {}

    fn close(&mut self) {}
}

pub fn ready() -> Result<(), &'static str> {
    Err("There is no dictation on this system")
}

pub fn allowed() -> Option<Result<(), Need>> {
    None
}

pub fn ask(_done: impl Fn(Result<(), Need>) + Clone + Send + Sync + 'static) {}

pub fn own_languages() -> Vec<String> {
    Vec::new()
}

pub fn name(code: &str) -> String {
    code.to_string()
}

pub fn known() -> Vec<String> {
    Vec::new()
}

pub fn languages() -> Vec<Language> {
    Vec::new()
}

pub fn permission_page(_need: Need) -> &'static str {
    ""
}

pub const LANGUAGES_PAGE: &str = "";
