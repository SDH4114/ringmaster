//! The Ringmaster core. Fixed: the user layer configures it or calls Actions,
//! but never changes it.

pub mod action;
pub mod copymode;
#[cfg_attr(not(target_os = "macos"), path = "../linux/emoji.rs")]
pub mod emoji;
pub mod fonts;
pub mod grapheme;
pub mod graphics;
pub mod grid;
pub mod input;
pub mod keybind;
pub mod layout;
pub mod parser;
pub mod pictures;
pub mod pty;
pub mod render;
pub mod scene;
pub mod search;
pub mod shell;
pub mod sixel;
pub mod status;
