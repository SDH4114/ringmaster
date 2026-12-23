//! Keyboard: winit key events -> keybind triggers and xterm byte sequences.

use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};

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

/// The same for a key press winit didn't see: `plain` is what the key types
/// without modifiers. The layout's key first, then the physical (US) one.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub fn triggers_at(physical: PhysicalKey, plain: &str, mods: u8) -> Vec<Trigger> {
    use KeyCode as K;
    let named = match physical {
        PhysicalKey::Code(c) => match c {
            K::Enter => Some(NamedKey::Enter),
            K::Tab => Some(NamedKey::Tab),
            K::Backspace => Some(NamedKey::Backspace),
            K::Escape => Some(NamedKey::Escape),
            K::Delete => Some(NamedKey::Delete),
            K::Home => Some(NamedKey::Home),
            K::End => Some(NamedKey::End),
            K::PageUp => Some(NamedKey::PageUp),
            K::PageDown => Some(NamedKey::PageDown),
            K::ArrowUp => Some(NamedKey::ArrowUp),
            K::ArrowDown => Some(NamedKey::ArrowDown),
            K::ArrowLeft => Some(NamedKey::ArrowLeft),
            K::ArrowRight => Some(NamedKey::ArrowRight),
            _ => None,
        },
        _ => None,
    };
    if let Some(n) = named {
        return trigger_for(&Key::Named(n), mods).into_iter().collect();
    }
    let us = physical_char(physical).map(|c| c.to_string());
    [Some(plain.to_string()), us]
        .into_iter()
        .flatten()
        .filter(|c| !c.chars().any(char::is_control))
        .filter_map(|c| trigger_for(&Key::Character(c.as_str().into()), mods))
        .collect()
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
    pub action: KeyAction,
    /// Left/right modifier, numpad key.
    pub location: KeyLocation,
}

/// Press, autorepeat or release (kitty's event types 1, 2, 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum KeyAction {
    #[default]
    Press,
    Repeat,
    Release,
}

/// Kitty keyboard flags (progressive enhancement).
pub mod kitty {
    /// Disambiguate escape codes (any flag turns the protocol on; this
    /// one alone changes only ambiguous keys).
    #[cfg_attr(not(test), allow(dead_code))]
    pub const DISAMBIGUATE: u8 = 1;
    /// Report repeat and release events.
    pub const REPORT_EVENTS: u8 = 2;
    /// Report the shifted key and the base (US) layout key.
    pub const REPORT_ALTERNATES: u8 = 4;
    /// Report all keys (text too) as escape codes.
    pub const ALL_AS_ESCAPES: u8 = 8;
    /// Report the text a key types.
    pub const REPORT_TEXT: u8 = 16;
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

/// Bytes to send to the shell for a key event, or None if the key sends
/// nothing (Cmd combos, bare modifiers, dead keys, releases without the
/// kitty protocol...).
pub fn encode(input: &KeyInput) -> Option<Vec<u8>> {
    if input.kitty != 0 {
        return encode_kitty(input);
    }
    if input.action == KeyAction::Release {
        return None;
    }
    encode_legacy(input)
}

/// A key in kitty's table: (code, final byte, is a modifier key).
fn kitty_functional(key: &Key, location: KeyLocation) -> Option<(u32, u8, bool)> {
    use NamedKey::*;
    let numpad = location == KeyLocation::Numpad;
    let right = location == KeyLocation::Right;
    if let Key::Character(s) = key
        && numpad
    {
        let code = match s.chars().next()? {
            c @ '0'..='9' => 57399 + (c as u32 - '0' as u32),
            '.' => 57409,
            '/' => 57410,
            '*' => 57411,
            '-' => 57412,
            '+' => 57413,
            '=' => 57415,
            ',' => 57416,
            _ => return None,
        };
        return Some((code, b'u', false));
    }
    let Key::Named(named) = key else {
        return None;
    };
    let f = |n: u32| (n, b'~', false);
    let u = |n: u32| (n, b'u', false);
    let m = |n: u32| (n, b'u', true);
    let special = |c: u8| (1, c, false);
    Some(match named {
        Escape => u(27),
        Enter if numpad => u(57414),
        Enter => u(13),
        Tab => u(9),
        Backspace => u(127),
        Insert => f(2),
        Delete => f(3),
        ArrowLeft => special(b'D'),
        ArrowRight => special(b'C'),
        ArrowUp => special(b'A'),
        ArrowDown => special(b'B'),
        PageUp => f(5),
        PageDown => f(6),
        Home => special(b'H'),
        End => special(b'F'),
        CapsLock => m(57358),
        ScrollLock => u(57359),
        NumLock => m(57360),
        PrintScreen => u(57361),
        Pause => u(57362),
        ContextMenu => u(57363),
        F1 => special(b'P'),
        F2 => special(b'Q'),
        F3 => f(13),
        F4 => special(b'S'),
        F5 => f(15),
        F6 => f(17),
        F7 => f(18),
        F8 => f(19),
        F9 => f(20),
        F10 => f(21),
        F11 => f(23),
        F12 => f(24),
        F13 => u(57376),
        F14 => u(57377),
        F15 => u(57378),
        F16 => u(57379),
        F17 => u(57380),
        F18 => u(57381),
        F19 => u(57382),
        F20 => u(57383),
        F21 => u(57384),
        F22 => u(57385),
        F23 => u(57386),
        F24 => u(57387),
        F25 => u(57388),
        MediaPlay => u(57428),
        MediaPause => u(57429),
        MediaPlayPause => u(57430),
        MediaStop => u(57432),
        MediaFastForward => u(57433),
        MediaRewind => u(57434),
        MediaTrackNext => u(57435),
        MediaTrackPrevious => u(57436),
        MediaRecord => u(57437),
        AudioVolumeDown => u(57438),
        AudioVolumeUp => u(57439),
        AudioVolumeMute => u(57440),
        Shift if right => m(57447),
        Shift => m(57441),
        Control if right => m(57448),
        Control => m(57442),
        Alt if right => m(57449),
        Alt => m(57443),
        Super | Meta if right => m(57450),
        Super | Meta => m(57444),
        Hyper if right => m(57451),
        Hyper => m(57445),
        Space => u(32),
        _ => return None,
    })
}

fn is_control(c: char) -> bool {
    (c as u32) < 0x20 || c == '\u{7f}' || ('\u{80}'..='\u{9f}').contains(&c)
}

/// Kitty keyboard protocol (progressive enhancement), as Ghostty does
/// it: `CSI code[:shifted[:base]] ; mods[:event] ; text u`, or the
/// special forms (`CSI 1;mods A`) for arrows, Home, End, F1, F2, F4.
fn encode_kitty(input: &KeyInput) -> Option<Vec<u8>> {
    let f = input.kitty;
    let all = f & kitty::ALL_AS_ESCAPES != 0;
    let events = f & kitty::REPORT_EVENTS != 0;
    let release = input.action == KeyAction::Release;
    let named = |n: NamedKey| matches!(input.key, Key::Named(k) if *k == n);
    let enter_tab_bs = named(NamedKey::Enter) || named(NamedKey::Tab) || named(NamedKey::Backspace);
    if release && (!events || (!all && enter_tab_bs)) {
        return None;
    }
    let m = input.mods;
    let text = input
        .text
        .filter(|t| !t.is_empty() && !t.chars().any(is_control));
    // Mods the layout used up to make the text (Shift for "A", Option
    // for "å" unless Option is Alt) don't count as shortcut mods.
    let mut consumed = 0;
    if text.is_some() {
        consumed |= mods::SHIFT;
        if !input.option_as_alt {
            consumed |= mods::ALT;
        }
    }
    let binding = m & !consumed & (mods::SHIFT | mods::CTRL | mods::ALT | mods::SUPER);
    if binding & mods::SUPER != 0 && !all {
        return None; // Cmd combos stay Ringmaster's own.
    }
    let plain = match input.key_plain {
        Key::Character(s) => s.chars().next(),
        _ => None,
    };
    let entry = kitty_functional(input.key, input.location).or_else(|| {
        // Ctrl/Alt on a non-Latin layout: report the Latin key, so apps see
        // ctrl+c, not ctrl+с (Ringmaster does the same in legacy mode).
        let base = plain?;
        let base = if binding & (mods::CTRL | mods::ALT) != 0 && !base.is_ascii() {
            input.physical.unwrap_or(base)
        } else {
            base
        };
        Some((
            base.to_lowercase().next().unwrap_or(base) as u32,
            b'u',
            false,
        ))
    });

    if !all {
        // Enter, Tab and Backspace stay legacy without mods, so a shell
        // still works after a program left the mode on.
        if binding == 0 {
            if named(NamedKey::Enter) {
                return Some(b"\r".to_vec());
            }
            if named(NamedKey::Tab) {
                return Some(b"\t".to_vec());
            }
            if named(NamedKey::Backspace) {
                return Some(vec![0x7f]);
            }
        }
        if let Some(t) = text
            && binding == 0
            && !release
        {
            return Some(t.as_bytes().to_vec());
        }
    }
    let Some((code, last, modifier)) = entry else {
        return (!release).then_some(text?.as_bytes().to_vec());
    };
    if modifier && !all {
        return None;
    }

    // Kitty mods: shift 1, alt 2, ctrl 4, super 8 (all held, consumed
    // or not), sent as 1 + bits.
    let bits = (m & mods::SHIFT != 0) as u32
        + 2 * (m & mods::ALT != 0) as u32
        + 4 * (m & mods::CTRL != 0) as u32
        + 8 * (m & mods::SUPER != 0) as u32;
    let mods_value = bits + 1;
    let event = match (events, input.action) {
        (true, KeyAction::Repeat) => Some(2),
        (true, KeyAction::Release) => Some(3),
        _ => None,
    };
    if last != b'u' && last != b'~' {
        // CSI 1;mods A
        return Some(
            match (event, mods_value) {
                (Some(e), mv) => format!("\x1b[1;{mv}:{e}{}", last as char),
                (None, 1) => format!("\x1b[{}", last as char),
                (None, mv) => format!("\x1b[1;{mv}{}", last as char),
            }
            .into_bytes(),
        );
    }

    let mut out = format!("\x1b[{code}");
    if f & kitty::REPORT_ALTERNATES != 0 && !is_control(char::from_u32(code).unwrap_or('\0')) {
        let first = input.text.and_then(|t| t.chars().next());
        let single = input.text.is_some_and(|t| t.chars().count() == 1);
        let shifted = first.filter(|c| *c as u32 != code && m & mods::SHIFT != 0);
        let base = input
            .physical
            .filter(|b| *b as u32 != code && (first != Some(*b) && (single || first.is_none())));
        if let Some(s) = shifted {
            out.push_str(&format!(":{}", s as u32));
        }
        if let Some(b) = base {
            if shifted.is_none() {
                out.push(':');
            }
            out.push_str(&format!(":{}", b as u32));
        }
    }
    let mut wrote_mods = false;
    if let Some(e) = event {
        out.push_str(&format!(";{mods_value}:{e}"));
        wrote_mods = true;
    } else if mods_value > 1 {
        out.push_str(&format!(";{mods_value}"));
        wrote_mods = true;
    }
    // Text the key types (not with Ctrl/Cmd, or Alt when it is Alt).
    let prevents =
        m & (mods::CTRL | mods::SUPER) != 0 || (m & mods::ALT != 0 && input.option_as_alt);
    if f & kitty::REPORT_TEXT != 0
        && !release
        && !prevents
        && let Some(t) = input.text
    {
        let cps: Vec<String> = t
            .chars()
            .filter(|c| !is_control(*c))
            .map(|c| (c as u32).to_string())
            .collect();
        if !cps.is_empty() {
            if !wrote_mods {
                out.push(';');
            }
            out.push(';');
            out.push_str(&cps.join(":"));
        }
    }
    out.push(last as char);
    Some(out.into_bytes())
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

/// Wheel reports in pixels (private mode 7503, Ringmaster's own): an SGR
/// wheel report with the distance as a fourth field,
/// `ESC [ < 64+dir ; col ; row ; px M`, one per axis that moved.
/// `dx`/`dy` are whole pixels, positive = right / down (content moves up).
pub fn encode_pixel_wheel(dx: i64, dy: i64, col: usize, row: usize, mods_held: u8) -> Vec<u8> {
    let mut extra = 0;
    if mods_held & mods::SHIFT != 0 {
        extra += 4;
    }
    if mods_held & mods::ALT != 0 {
        extra += 8;
    }
    if mods_held & mods::CTRL != 0 {
        extra += 16;
    }
    let mut out = String::new();
    for (d, back, forth) in [(dy, 64, 65), (dx, 66, 67)] {
        if d != 0 {
            let cb = if d < 0 { back } else { forth } + extra;
            out.push_str(&format!(
                "\x1b[<{cb};{};{};{}M",
                col + 1,
                row + 1,
                d.unsigned_abs()
            ));
        }
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_wheel_reports_carry_the_distance() {
        assert_eq!(encode_pixel_wheel(0, 0, 0, 0, 0), b"");
        assert_eq!(encode_pixel_wheel(0, 7, 2, 3, 0), b"\x1b[<65;3;4;7M");
        assert_eq!(
            encode_pixel_wheel(-5, -1, 0, 0, mods::CTRL),
            b"\x1b[<80;1;1;1M\x1b[<82;1;1;5M"
        );
    }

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
            action: KeyAction::Press,
            location: KeyLocation::Standard,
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
            action: KeyAction::Press,
            location: KeyLocation::Standard,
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
            action: KeyAction::Press,
            location: KeyLocation::Standard,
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

    fn kev(key: Key, text: Option<&str>, mods: u8, flags: u8, action: KeyAction) -> Option<String> {
        let plain = match &key {
            Key::Character(s) => Key::Character(s.to_lowercase().as_str().into()),
            k => k.clone(),
        };
        encode(&KeyInput {
            key: &key,
            key_plain: &plain,
            text,
            physical: match &plain {
                Key::Character(s) => s.chars().next(),
                _ => None,
            },
            mods,
            app_cursor: false,
            option_as_alt: false,
            kitty: flags,
            action,
            location: KeyLocation::Standard,
        })
        .map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn kitty_events_alternates_and_text() {
        use KeyAction::*;
        let ev = kitty::DISAMBIGUATE | kitty::REPORT_EVENTS;
        // Text keys: press is text, release is reported.
        assert_eq!(kev(ch("a"), Some("a"), 0, ev, Press).as_deref(), Some("a"));
        assert_eq!(
            kev(ch("a"), None, 0, ev, Release).as_deref(),
            Some("\x1b[97;1:3u")
        );
        assert_eq!(kev(ch("a"), Some("a"), 0, ev, Repeat).as_deref(), Some("a"));
        // Without the flag releases send nothing.
        assert_eq!(kev(ch("a"), None, 0, kitty::DISAMBIGUATE, Release), None);
        // Enter: no release unless all keys are escapes.
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(kev(enter.clone(), None, 0, ev, Release), None);
        assert_eq!(
            kev(enter, None, 0, ev | kitty::ALL_AS_ESCAPES, Release).as_deref(),
            Some("\x1b[13;1:3u")
        );
        // Arrows: special form with the event.
        let up = Key::Named(NamedKey::ArrowUp);
        assert_eq!(
            kev(up.clone(), None, 0, ev, Repeat).as_deref(),
            Some("\x1b[1;1:2A")
        );
        assert_eq!(
            kev(up, None, mods::SHIFT, ev, Press).as_deref(),
            Some("\x1b[1;2A")
        );
        // Alternates: shift+a reports A and nothing else.
        let alt = kitty::DISAMBIGUATE | kitty::ALL_AS_ESCAPES | kitty::REPORT_ALTERNATES;
        assert_eq!(
            kev(ch("A"), Some("A"), mods::SHIFT, alt, Press).as_deref(),
            Some("\x1b[97:65;2u")
        );
        // Associated text.
        let txt = kitty::DISAMBIGUATE | kitty::ALL_AS_ESCAPES | kitty::REPORT_TEXT;
        assert_eq!(
            kev(ch("a"), Some("a"), 0, txt, Press).as_deref(),
            Some("\x1b[97;;97u")
        );
        assert_eq!(
            kev(ch("A"), Some("A"), mods::SHIFT, txt, Press).as_deref(),
            Some("\x1b[97;2;65u")
        );
        assert_eq!(
            kev(ch("c"), None, mods::CTRL, txt, Press).as_deref(),
            Some("\x1b[99;5u")
        );
        // Modifier keys only with all keys as escapes.
        let shift = Key::Named(NamedKey::Shift);
        assert_eq!(kev(shift.clone(), None, mods::SHIFT, ev, Press), None);
        assert_eq!(
            kev(shift, None, mods::SHIFT, ev | kitty::ALL_AS_ESCAPES, Press).as_deref(),
            Some("\x1b[57441;2u")
        );
        // F3 and F1.
        let f3 = Key::Named(NamedKey::F3);
        assert_eq!(
            kev(f3, None, 0, kitty::DISAMBIGUATE, Press).as_deref(),
            Some("\x1b[13~")
        );
        let f1 = Key::Named(NamedKey::F1);
        assert_eq!(
            kev(f1, None, mods::CTRL, kitty::DISAMBIGUATE, Press).as_deref(),
            Some("\x1b[1;5P")
        );
    }

    /// What `ring edit` asks for (flags 29): ⌘ keys reach it as escapes
    /// with the US key as the base, and no text.
    #[test]
    fn kitty_flags_of_the_editor_send_cmd_keys() {
        let f = kitty::DISAMBIGUATE
            | kitty::REPORT_ALTERNATES
            | kitty::ALL_AS_ESCAPES
            | kitty::REPORT_TEXT;
        assert_eq!(f, 29);
        assert_eq!(
            kenc(ch("s"), ch("s"), Some("s"), mods::SUPER, f),
            Some(b"\x1b[115::99;9u".to_vec()),
            "physical key is 'c' in this helper"
        );
        assert_eq!(
            kenc(ch("x"), ch("x"), Some("x"), 0, f),
            Some(b"\x1b[120::99;;120u".to_vec())
        );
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
