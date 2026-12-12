//! The platform on Linux (and other Unix desktops): what `macos.rs` does
//! with AppKit, done with freedesktop tools where a desktop has them
//! (zenity or kdialog for dialogs, notify-send, gsettings), or not at all
//! (Dock badge, title bar color, global hotkeys: Wayland gives an app no
//! global keys). Every function has the macOS signature, so the rest of
//! Ringmaster calls `os::` the same way on both.

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use winit::window::Window;

/// A number that orders windows by when they were made.
pub fn ns_id(window: &Window) -> usize {
    u64::from(window.id()) as usize
}

/// The window's number, as `window_number_at` answers.
pub fn window_number(window: &Window) -> isize {
    u64::from(window.id()) as isize
}

/// The window under a screen point. Wayland doesn't tell an app where
/// windows are, and X11 only through a round trip per window: 0 (none),
/// so a drag outside the window opens a new window.
pub fn window_number_at(_x: f64, _y: f64) -> isize {
    0
}

pub fn disallow_native_tabs(_window: &Window) {}

/// No Dock: the count shows in the window title and the sidebar.
pub fn set_dock_badge(_label: Option<&str>) {}

/// The window manager's maximize, like the green button's zoom.
pub fn toggle_zoom(window: &Window) {
    window.set_maximized(!window.is_maximized());
}

pub fn toggle_app_hidden() {}

pub fn activate_app() {}

pub mod hotkeys {
    use crate::engine::keybind::Trigger;

    /// Global hotkeys need the desktop (a GNOME/KDE shortcut that runs
    /// `ring do <action>`); every one is reported as not registered.
    pub fn register(
        triggers: &[Trigger],
        _callback: impl Fn(u32) + Send + 'static,
    ) -> Vec<Trigger> {
        triggers.to_vec()
    }
}

pub fn set_titlebar_background(_window: &Window, _rgb: u32, _opacity: f32) {}

/// The compositor blurs (KDE's blur effect, Hyprland) or doesn't.
pub fn set_blur(_window: &Window, _radius: u32) {}

/// The first of these installed, cached.
fn tool(names: &[&'static str]) -> Option<&'static str> {
    names.iter().copied().find(|n| on_path(n))
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let p = dir.join(name);
            p.is_file()
                && std::fs::metadata(&p).is_ok_and(|m| {
                    use std::os::unix::fs::PermissionsExt;
                    m.permissions().mode() & 0o111 != 0
                })
        })
    })
}

/// A yes/no question; `on_ok` runs if the answer is `ok`. zenity (GNOME)
/// or kdialog (KDE) asks; it is modal like the macOS sheet. Without
/// either, the question goes to stderr and the action runs: these are
/// confirmations of things the user just asked for.
pub fn confirm_sheet(
    _window: &Window,
    message: &str,
    info: &str,
    ok: &str,
    on_ok: impl Fn() + 'static,
) {
    let answer = match tool(&["zenity", "kdialog"]) {
        Some("zenity") => Command::new("zenity")
            .args(["--question", "--title=Ringmaster", "--no-wrap"])
            .arg(format!("--text={message}\n\n{info}"))
            .arg(format!("--ok-label={ok}"))
            .arg("--cancel-label=Cancel")
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success()),
        Some(_) => Command::new("kdialog")
            .args(["--title", "Ringmaster", "--warningcontinuecancel"])
            .arg(format!("{message}\n\n{info}"))
            .args(["--continue-label", ok])
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success()),
        None => {
            eprintln!("ring: {message} {info} (no zenity or kdialog to ask: going ahead)");
            Ok(true)
        }
    };
    if answer.unwrap_or(false) {
        on_ok();
    }
}

/// The desktop's folder picker (zenity or kdialog), starting in `start`.
pub fn choose_folder(
    _window: &Window,
    start: &std::path::Path,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    let mut start = start.to_string_lossy().into_owned();
    if !start.ends_with('/') {
        start.push('/');
    }
    let out = match tool(&["zenity", "kdialog"]) {
        Some("zenity") => Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title=Folder for the new space",
            ])
            .arg(format!("--filename={start}"))
            .stderr(Stdio::null())
            .output(),
        Some(_) => Command::new("kdialog")
            .args([
                "--title",
                "Folder for the new space",
                "--getexistingdirectory",
            ])
            .arg(&start)
            .stderr(Stdio::null())
            .output(),
        None => {
            eprintln!("ring: no zenity or kdialog for a folder picker: type the folder instead");
            return;
        }
    };
    if let Ok(o) = out
        && o.status.success()
    {
        let path = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !path.is_empty() {
            on_pick(std::path::PathBuf::from(path));
        }
    }
}

/// A desktop notification through notify-send (libnotify). Returns
/// whether it was handed over.
pub fn notify(title: &str, body: &str) -> bool {
    if !on_path("notify-send") {
        return false;
    }
    Command::new("notify-send")
        .args(["--app-name=Ringmaster", "--icon=utilities-terminal"])
        .arg(title)
        .arg(body)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// No Dock icon to click.
pub fn on_reopen(_f: impl Fn() + Send + Sync + 'static) {}

/// A GNOME setting (`gsettings get`), read at most every 2 s per key: the
/// theme check asks often.
fn gsetting(schema: &str, key: &str) -> Option<String> {
    type Cached = Vec<((String, String), Instant, Option<String>)>;
    static CACHE: Mutex<Cached> = Mutex::new(Vec::new());
    let id = (schema.to_string(), key.to_string());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, at, v)) = cache.iter().find(|(k, _, _)| *k == id)
        && at.elapsed() < Duration::from_secs(2)
    {
        return v.clone();
    }
    let v = on_path("gsettings")
        .then(|| {
            Command::new("gsettings")
                .args(["get", schema, key])
                .stderr(Stdio::null())
                .output()
                .ok()
        })
        .flatten()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .trim_matches('\'')
                .to_string()
        });
    cache.retain(|(k, _, _)| *k != id);
    cache.push((id, Instant::now(), v.clone()));
    v
}

/// GNOME's "reduce animation" (animations off).
pub fn reduce_motion() -> bool {
    gsetting("org.gnome.desktop.interface", "enable-animations").as_deref() == Some("false")
}

/// The desktop prefers dark: GNOME/KDE's color-scheme (`prefer-dark`), or
/// a GTK theme named dark. A desktop that says nothing (no gsettings: a
/// bare window manager) gets Ringmaster's own default, dark.
pub fn system_dark() -> bool {
    if let Ok(t) = std::env::var("GTK_THEME") {
        return t.to_lowercase().contains("dark");
    }
    let Some(scheme) = gsetting("org.gnome.desktop.interface", "color-scheme") else {
        return true;
    };
    if scheme.contains("dark") {
        return true;
    }
    if scheme.contains("light") {
        return false;
    }
    gsetting("org.gnome.desktop.interface", "gtk-theme")
        .is_some_and(|t| t.to_lowercase().contains("dark"))
}

pub fn double_click_interval() -> Option<f64> {
    None
}

/// GNOME 47's accent color by name (blue, teal, green...), as its
/// libadwaita colors.
pub fn system_accent() -> Option<u32> {
    let name = gsetting("org.gnome.desktop.interface", "accent-color")?;
    Some(match name.as_str() {
        "blue" => 0x3584e4,
        "teal" => 0x2190a4,
        "green" => 0x3a944a,
        "yellow" => 0xc88800,
        "orange" => 0xed5b00,
        "red" => 0xe62d42,
        "pink" => 0xd56199,
        "purple" => 0x9141ac,
        "slate" => 0x6f8396,
        _ => return None,
    })
}

/// The clipboard tool for this session: wl-copy/wl-paste on Wayland,
/// xclip or xsel on X11. None when none is installed.
pub fn clipboard_command(paste: bool) -> Option<Command> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let (program, args): (&str, &[&str]) = match () {
        _ if wayland && paste && on_path("wl-paste") => ("wl-paste", &["--no-newline"]),
        _ if wayland && !paste && on_path("wl-copy") => ("wl-copy", &[]),
        _ if on_path("xclip") && paste => ("xclip", &["-selection", "clipboard", "-o"]),
        _ if on_path("xclip") => ("xclip", &["-selection", "clipboard", "-i"]),
        _ if on_path("xsel") && paste => ("xsel", &["--clipboard", "--output"]),
        _ if on_path("xsel") => ("xsel", &["--clipboard", "--input"]),
        _ => {
            eprintln!("ring: no clipboard tool (install wl-clipboard or xclip)");
            return None;
        }
    };
    let mut c = Command::new(program);
    c.args(args);
    Some(c)
}

/// Opens files and links with their default app (`xdg-open`).
pub fn open_command() -> Command {
    Command::new("xdg-open")
}

/// Plays a sound file without waiting: PipeWire, PulseAudio or ALSA.
pub fn sound_command() -> Option<Command> {
    tool(&["pw-play", "paplay", "aplay"]).map(Command::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_on_path() {
        assert!(on_path("sh"));
        assert!(!on_path("no-such-program-ring-test"));
    }
}
