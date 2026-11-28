//! Keyboard: winit key events -> keybind triggers and xterm byte sequences.

use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

use super::keybind::{KeyName, Trigger, mods};

pub fn mods_bits(m: ModifiersState) -> u8 {
    let mut bits = 0;
    if m.shift_key() {
        bits |= mods::SHIFT;
    }
    if m.control_key() {
        bits |= mods::CTRL;
    }
    if m.alt_key() {
        bits |= mods::ALT;
    }
    if m.super_key() {
        bits |= mods::SUPER;
    }
    bits
}

fn named_key_name(key: NamedKey) -> Option<KeyName> {
    use NamedKey::*;
    let name = match key {
        Space => return Some(KeyName::Char(' ')),
        Enter => "enter",
        Tab => "tab",
        Backspace => "backspace",
        Escape => "escape",
        Delete => "delete",
        Insert => "insert",
        Home => "home",
        End => "end",
        PageUp => "page_up",
        PageDown => "page_down",
        ArrowUp => "arrow_up",
        ArrowDown => "arrow_down",
        ArrowLeft => "arrow_left",
        ArrowRight => "arrow_right",
        F1 => "f1",
        F2 => "f2",
        F3 => "f3",
        F4 => "f4",
        F5 => "f5",
        F6 => "f6",
        F7 => "f7",
        F8 => "f8",
        F9 => "f9",
        F10 => "f10",
        F11 => "f11",
        F12 => "f12",
        _ => return None,
    };
    Some(KeyName::Named(name.to_string()))
}

/// The trigger for a key press. `key` must be the key WITHOUT modifiers,
/// so Cmd+Shift+, matches `super+shift+,` and not `super+shift+<`.
pub fn trigger_for(key: &Key, mods: u8) -> Option<Trigger> {
    let key = match key {
        Key::Character(s) => {
            let c = s.chars().next()?;
            KeyName::Char(c.to_lowercase().next().unwrap_or(c))
        }
        Key::Named(n) => named_key_name(*n)?,
        _ => return None,
    };
    Some(Trigger { mods, key })
}

/// Control-key byte for `c` (Ctrl+A = 0x01 ...), if there is one.
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

pub struct KeyInput<'a> {
    /// Logical key with modifiers applied by the keyboard layout.
    pub key: &'a Key,
    /// Same key without modifiers.
    pub key_plain: &'a Key,
    /// Text the layout produced, if any.
    pub text: Option<&'a str>,
    /// The US-layout character of the physical key (see [`physical_char`]).
    pub physical: Option<char>,
    pub mods: u8,
    pub app_cursor: bool,
    pub option_as_alt: bool,
    /// Kitty keyboard protocol flags from the app (0 = legacy).
    pub kitty: u8,
}

/// Kitty keyboard flags Silk understands.
pub mod kitty {
    /// Disambiguate escape codes.
    pub const DISAMBIGUATE: u8 = 1;
    /// Report all keys (text too) as escape codes.
    pub const ALL_AS_ESCAPES: u8 = 8;
}

/// The character a physical key has on a US layout. Used as a fallback so
/// Ctrl/Alt/Cmd shortcuts work on non-Latin layouts (Russian, Greek...),
/// where the K key produces `л` instead of `k`.
pub fn physical_char(key: PhysicalKey) -> Option<char> {
    use KeyCode::*;
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    if let Some(i) = LETTERS.iter().position(|&k| k == code) {
        return Some((b'a' + i as u8) as char);
    }
    if let Some(i) = DIGITS.iter().position(|&k| k == code) {
        return Some((b'0' + i as u8) as char);
    }
    Some(match code {
        Comma => ',',
        Period => '.',
        Slash => '/',
        Semicolon => ';',
        Quote => '\'',
        BracketLeft => '[',
        BracketRight => ']',
        Backslash => '\\',
        Minus => '-',
        Equal => '=',
        Backquote => '`',
        _ => return None,
    })
}

/// Bytes to send to the shell for a key press, or None if the key sends
/// nothing (Cmd combos, bare modifiers, dead keys...).
pub fn encode(input: &KeyInput) -> Option<Vec<u8>> {
    if input.kitty & (kitty::DISAMBIGUATE | kitty::ALL_AS_ESCAPES) != 0
        && let Some(bytes) = encode_kitty(input)
    {
        return Some(bytes);
    }
    encode_legacy(input)
}

/// Kitty keyboard protocol (`CSI code;mods u`) for the keys whose legacy
/// encoding is ambiguous, or for all keys with ALL_AS_ESCAPES. None =
/// the legacy bytes are already what kitty sends (arrows, F-keys...).
fn encode_kitty(input: &KeyInput) -> Option<Vec<u8>> {
    let m = input.mods;
    let all = input.kitty & kitty::ALL_AS_ESCAPES != 0;
    let alt = m & mods::ALT != 0 && (input.option_as_alt || all);
    // Kitty modifier value: 1 + shift + 2*alt + 4*ctrl + 8*super.
    let bits = (m & mods::SHIFT != 0) as u8
        + 2 * alt as u8
        + 4 * (m & mods::CTRL != 0) as u8
        + 8 * (m & mods::SUPER != 0) as u8;
    if bits & 8 != 0 && !all {
        return None; // Cmd combos stay Silk's own.
    }
    let csi = |code: u32| {
        if bits == 0 {
            format!("\x1b[{code}u").into_bytes()
        } else {
            format!("\x1b[{code};{}u", bits + 1).into_bytes()
        }
    };
    if let Key::Named(named) = input.key {
        use NamedKey::*;
        let code = match named {
            Escape => 27,
            Enter => 13,
            Tab => 9,
            Backspace => 127,
            Space => 32,
            _ => return None,
        };
        // Escape is always ambiguous; Enter/Tab/Backspace only with mods.
        return (code == 27 || all || bits != 0).then(|| csi(code));
    }
    let plain = match input.key_plain {
        Key::Character(s) => s.chars().next(),
        _ => None,
    }?;
    // Ctrl/Alt on a non-Latin layout: report the Latin key, so apps see
    // ctrl+c, not ctrl+с (Silk does the same in legacy mode).
    let base = if bits & 6 != 0 && !plain.is_ascii() {
        input.physical.unwrap_or(plain)
    } else {
        plain
    };
    let code = base.to_lowercase().next().unwrap_or(base) as u32;
    // Plain and Shift+key still type text unless every key is an escape.
    let text_only = bits & !1 == 0;
    if text_only && !all {
        return None;
    }
    Some(csi(code))
}

fn encode_legacy(input: &KeyInput) -> Option<Vec<u8>> {
    let m = input.mods;
    if m & mods::SUPER != 0 {
        return None;
    }
    let shift = m & mods::SHIFT != 0;
    let ctrl = m & mods::CTRL != 0;
    let alt = m & mods::ALT != 0 && input.option_as_alt;
    // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl.
    let param = 1 + shift as u8 + 2 * (m & mods::ALT != 0) as u8 + 4 * ctrl as u8;

    if let Key::Named(named) = input.key {
        let cursor_key = |c: char| -> Vec<u8> {
            if param > 1 {
                format!("\x1b[1;{param}{c}").into_bytes()
            } else if input.app_cursor {
                format!("\x1bO{c}").into_bytes()
            } else {
                format!("\x1b[{c}").into_bytes()
            }
        };
        let tilde = |n: u8| -> Vec<u8> {
            if param > 1 {
                format!("\x1b[{n};{param}~").into_bytes()
            } else {
                format!("\x1b[{n}~").into_bytes()
            }
        };
        let ss3 = |c: char| -> Vec<u8> {
            if param > 1 {
                format!("\x1b[1;{param}{c}").into_bytes()
            } else {
                format!("\x1bO{c}").into_bytes()
            }
        };
        let esc_if_alt = |mut bytes: Vec<u8>| {
            if alt {
                bytes.insert(0, 0x1b);
            }
            bytes
        };
        use NamedKey::*;
        let bytes = match named {
            ArrowUp => cursor_key('A'),
            ArrowDown => cursor_key('B'),
            ArrowRight => cursor_key('C'),
            ArrowLeft => cursor_key('D'),
            Home => cursor_key('H'),
            End => cursor_key('F'),
            Insert => tilde(2),
            Delete => tilde(3),
            PageUp => tilde(5),
            PageDown => tilde(6),
            F1 => ss3('P'),
            F2 => ss3('Q'),
            F3 => ss3('R'),
            F4 => ss3('S'),
            F5 => tilde(15),
            F6 => tilde(17),
            F7 => tilde(18),
            F8 => tilde(19),
            F9 => tilde(20),
            F10 => tilde(21),
            F11 => tilde(23),
            F12 => tilde(24),
            Enter => esc_if_alt(b"\r".to_vec()),
            Tab if shift => b"\x1b[Z".to_vec(),
            Tab => esc_if_alt(b"\t".to_vec()),
            Backspace if ctrl => esc_if_alt(vec![0x08]),
            Backspace => esc_if_alt(vec![0x7f]),
            Escape => esc_if_alt(vec![0x1b]),
            Space if ctrl => esc_if_alt(vec![0x00]),
            Space => esc_if_alt(b" ".to_vec()),
            _ => return None,
        };
        return Some(bytes);
    }

    let plain = match input.key_plain {
        Key::Character(s) => s.chars().next(),
        _ => None,
    };

    let ctrl_char = plain
        .and_then(ctrl_byte)
        .or_else(|| input.physical.and_then(ctrl_byte));
    if ctrl && let Some(byte) = ctrl_char {
        let mut bytes = vec![byte];
        if alt {
            bytes.insert(0, 0x1b);
        }
        return Some(bytes);
    }

    // Alt+key: prefer the Latin key so Alt+B works on any layout.
    let alt_char = plain.filter(char::is_ascii).or(input.physical).or(plain);
    if alt && let Some(c) = alt_char {
        let c = if shift {
            c.to_uppercase().next().unwrap_or(c)
        } else {
            c
        };
        let mut bytes = vec![0x1b];
        bytes.extend_from_slice(c.to_string().as_bytes());
        return Some(bytes);
    }

    input
        .text
        .filter(|t| !t.is_empty())
        .map(|t| t.as_bytes().to_vec())
}

/// Mouse buttons as xterm numbers them.
pub mod mouse_button {
    pub const LEFT: u8 = 0;
    pub const MIDDLE: u8 = 1;
    pub const RIGHT: u8 = 2;
    /// Motion with no button held (mode 1003).
    pub const NONE: u8 = 3;
    pub const WHEEL_UP: u8 = 64;
    pub const WHEEL_DOWN: u8 = 65;
}

/// What happened, for mouse reporting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// xterm mouse report for `button` at cell (`col`, `row`), 0-based.
/// `sgr` selects the SGR (1006) encoding; otherwise the classic X10 one,
/// which can't describe cells past 222 (returns None there).
pub fn encode_mouse(
    button: u8,
    action: MouseAction,
    col: usize,
    row: usize,
    mods_held: u8,
    sgr: bool,
) -> Option<Vec<u8>> {
    let mut cb = button;
    if !sgr && action == MouseAction::Release {
        cb = 3;
    }
    if mods_held & mods::SHIFT != 0 {
        cb += 4;
    }
    if mods_held & mods::ALT != 0 {
        cb += 8;
    }
    if mods_held & mods::CTRL != 0 {
        cb += 16;
    }
    if action == MouseAction::Motion {
        cb += 32;
    }
    if sgr {
        let end = if action == MouseAction::Release {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{cb};{};{}{end}", col + 1, row + 1).into_bytes());
    }
    let x = u8::try_from(col + 1 + 32).ok()?;
    let y = u8::try_from(row + 1 + 32).ok()?;
    Some(vec![0x1b, b'[', b'M', 32 + cb, x, y])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(
        key: Key,
        plain: Key,
        text: Option<&str>,
        mods: u8,
        app_cursor: bool,
    ) -> Option<Vec<u8>> {
        encode(&KeyInput {
            key: &key,
            key_plain: &plain,
            text,
            physical: None,
            mods,
            app_cursor,
            option_as_alt: true,
            kitty: 0,
        })
    }

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    #[test]
    fn text_and_ctrl() {
        assert_eq!(
            enc(ch("a"), ch("a"), Some("a"), 0, false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            enc(ch("c"), ch("c"), None, mods::CTRL, false),
            Some(vec![3])
        );
        assert_eq!(enc(ch("x"), ch("x"), Some("x"), mods::SUPER, false), None);
    }

    #[test]
    fn ctrl_works_on_non_latin_layout() {
        let bytes = encode(&KeyInput {
            key: &ch("с"),
            key_plain: &ch("с"),
            text: None,
            physical: Some('c'),
            mods: mods::CTRL,
            app_cursor: false,
            option_as_alt: false,
            kitty: 0,
        });
        assert_eq!(bytes, Some(vec![3]));
    }

    #[test]
    fn alt_prefixes_escape() {
        assert_eq!(
            enc(ch("∫"), ch("b"), Some("∫"), mods::ALT, false),
            Some(b"\x1bb".to_vec())
        );
    }

    #[test]
    fn arrows_respect_modes_and_mods() {
        let up = Key::Named(NamedKey::ArrowUp);
        assert_eq!(
            enc(up.clone(), up.clone(), None, 0, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            enc(up.clone(), up.clone(), None, 0, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            enc(up.clone(), up, None, mods::CTRL, false),
            Some(b"\x1b[1;5A".to_vec())
        );
    }

    #[test]
    fn special_keys() {
        let bs = Key::Named(NamedKey::Backspace);
        assert_eq!(enc(bs.clone(), bs, None, 0, false), Some(vec![0x7f]));
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(
            enc(tab.clone(), tab, None, mods::SHIFT, false),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn trigger_uses_plain_key() {
        let t = trigger_for(&ch(","), mods::SUPER | mods::SHIFT).unwrap();
        assert_eq!(t.key, KeyName::Char(','));
    }

    #[test]
    fn mouse_sgr_and_x10() {
        use super::mouse_button::*;
        assert_eq!(
            encode_mouse(LEFT, MouseAction::Press, 0, 0, 0, true).unwrap(),
            b"\x1b[<0;1;1M"
        );
        assert_eq!(
            encode_mouse(LEFT, MouseAction::Release, 4, 2, 0, true).unwrap(),
            b"\x1b[<0;5;3m"
        );
        assert_eq!(
            encode_mouse(WHEEL_UP, MouseAction::Press, 0, 0, mods::CTRL, true).unwrap(),
            b"\x1b[<80;1;1M"
        );
        assert_eq!(
            encode_mouse(LEFT, MouseAction::Motion, 1, 1, 0, true).unwrap(),
            b"\x1b[<32;2;2M"
        );
        assert_eq!(
            encode_mouse(RIGHT, MouseAction::Release, 0, 0, 0, false).unwrap(),
            vec![0x1b, b'[', b'M', 35, 33, 33]
        );
        assert!(encode_mouse(LEFT, MouseAction::Press, 300, 0, 0, false).is_none());
    }

    fn kenc(key: Key, plain: Key, text: Option<&str>, mods: u8, flags: u8) -> Option<Vec<u8>> {
        encode(&KeyInput {
            key: &key,
            key_plain: &plain,
            text,
            physical: Some('c'),
            mods,
            app_cursor: false,
            option_as_alt: false,
            kitty: flags,
        })
    }

    #[test]
    fn kitty_disambiguate() {
        use winit::keyboard::NamedKey;
        let f = kitty::DISAMBIGUATE;
        let esc = Key::Named(NamedKey::Escape);
        assert_eq!(
            kenc(esc.clone(), esc, None, 0, f),
            Some(b"\x1b[27u".to_vec())
        );
        // Text stays text, ctrl combos become CSI u.
        assert_eq!(kenc(ch("a"), ch("a"), Some("a"), 0, f), Some(b"a".to_vec()));
        assert_eq!(
            kenc(ch("c"), ch("c"), None, mods::CTRL, f),
            Some(b"\x1b[99;5u".to_vec())
        );
        // Russian layout: ctrl+с reports the Latin c.
        assert_eq!(
            kenc(ch("с"), ch("с"), None, mods::CTRL, f),
            Some(b"\x1b[99;5u".to_vec())
        );
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            kenc(enter.clone(), enter.clone(), None, 0, f),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            kenc(enter.clone(), enter, None, mods::SHIFT, f),
            Some(b"\x1b[13;2u".to_vec())
        );
        // Arrows keep their (already unambiguous) form.
        let up = Key::Named(NamedKey::ArrowUp);
        assert_eq!(kenc(up.clone(), up, None, 0, f), Some(b"\x1b[A".to_vec()));
    }

    #[test]
    fn kitty_all_keys_as_escapes() {
        let f = kitty::DISAMBIGUATE | kitty::ALL_AS_ESCAPES;
        assert_eq!(
            kenc(ch("a"), ch("a"), Some("a"), 0, f),
            Some(b"\x1b[97u".to_vec())
        );
        assert_eq!(
            kenc(ch("A"), ch("a"), Some("A"), mods::SHIFT, f),
            Some(b"\x1b[97;2u".to_vec())
        );
    }
}
