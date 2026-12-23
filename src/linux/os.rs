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

/// While it lives the computer doesn't fall asleep by itself (needs
/// systemd). The screen may still turn off, and a closed lid still puts it
/// to sleep.
pub struct Awake(std::process::Child);

impl Awake {
    /// `why` is what `systemd-inhibit --list` shows.
    pub fn hold(why: &str) -> Option<Awake> {
        Command::new(tool(&["systemd-inhibit"])?)
            .args(["--what=sleep:idle", "--who=Ringmaster", "--mode=block"])
            // Ends when nobody holds its input any more, also when this
            // process is killed.
            .args([&format!("--why={why}"), "cat"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
            .map(Awake)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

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
    if confirmation(tool(&["zenity", "kdialog"]), message, info, ok).unwrap_or_else(|| {
        eprintln!("ring: {message} (no zenity or kdialog to ask: going ahead)");
        true
    }) {
        on_ok();
    }
}

/// Approving a project script or Git operation always requires a real answer.
pub fn confirm_required(
    _window: &Window,
    message: &str,
    info: &str,
    ok: &str,
    on_ok: impl Fn() + 'static,
) {
    match confirmation(tool(&["zenity", "kdialog"]), message, info, ok) {
        Some(true) => on_ok(),
        Some(false) => {}
        None => eprintln!("ring: cancelled, install zenity or kdialog to confirm"),
    }
}

/// Two ways to go on and Cancel; `on_pick` gets which. No dialog tool = no.
pub fn confirm_choice(
    _window: &Window,
    message: &str,
    info: &str,
    ways: [&str; 2],
    on_pick: impl Fn(usize) + 'static,
) {
    let text = format!("{message}\n\n{info}");
    let picked = match tool(&["zenity", "kdialog"]) {
        // It prints the extra button, and ends like Cancel for it.
        Some("zenity") => Command::new("zenity")
            .args([
                "--question",
                "--title=Ringmaster",
                "--no-wrap",
                "--no-markup",
            ])
            .arg(format!("--text={text}"))
            .arg(format!("--ok-label={}", ways[0]))
            .arg(format!("--extra-button={}", ways[1]))
            .arg("--cancel-label=Cancel")
            .stderr(Stdio::null())
            .output()
            .ok()
            .and_then(|o| match o.status.success() {
                true => Some(0),
                false => (String::from_utf8_lossy(&o.stdout).trim() == ways[1]).then_some(1),
            }),
        Some(_) => Command::new("kdialog")
            .args(["--title", "Ringmaster", "--warningyesnocancel", &text])
            .args(["--yes-label", ways[0], "--no-label", ways[1]])
            .stderr(Stdio::null())
            .status()
            .ok()
            .and_then(|s| s.code())
            .and_then(|c| usize::try_from(c).ok())
            .filter(|c| *c < 2),
        None => {
            eprintln!("ring: cancelled, install zenity or kdialog to confirm");
            None
        }
    };
    if let Some(way) = picked {
        on_pick(way);
    }
}

/// `confirm_required` that also reports Cancel (and no dialog tool = no).
pub fn confirm_answer(
    _window: &Window,
    message: &str,
    info: &str,
    ok: &str,
    on_answer: impl Fn(bool) + 'static,
) {
    on_answer(confirmation(tool(&["zenity", "kdialog"]), message, info, ok).unwrap_or(false));
}

fn confirmation(dialog: Option<&str>, message: &str, info: &str, ok: &str) -> Option<bool> {
    let answer = match dialog {
        Some("zenity") => Command::new("zenity")
            .args([
                "--question",
                "--title=Ringmaster",
                "--no-wrap",
                "--no-markup",
            ])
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
        None => return None,
    };
    Some(answer.unwrap_or(false))
}

#[test]
fn missing_dialog_is_not_consent() {
    assert_eq!(confirmation(None, "Trust?", "setup", "Allow"), None);
}

/// The desktop's folder picker (zenity or kdialog), starting in `start`.
pub fn choose_folder(
    _window: &Window,
    start: &std::path::Path,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    open_panel(start, "Folder for the new space", false, on_pick);
}

/// Like `choose_folder`, for a file.
pub fn choose_file(
    _window: &Window,
    start: &std::path::Path,
    message: &str,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    open_panel(start, message, true, on_pick);
}

/// The desktop's save dialog, for a new file `name`. `on_pick` isn't
/// called on Cancel.
pub fn choose_save(
    _window: &Window,
    start: &std::path::Path,
    name: &str,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    let file = start.join(name);
    let out = match tool(&["zenity", "kdialog"]) {
        Some("zenity") => Command::new("zenity")
            .args(["--file-selection", "--save", "--confirm-overwrite"])
            .arg(format!("--filename={}", file.display()))
            .stderr(Stdio::null())
            .output(),
        Some(_) => Command::new("kdialog")
            .arg("--getsavefilename")
            .arg(&file)
            .stderr(Stdio::null())
            .output(),
        None => {
            eprintln!("ring: no zenity or kdialog for a save dialog");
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

/// Puts a PNG on the clipboard (wl-copy or xclip).
pub fn copy_picture(png: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let (program, args): (_, &[&str]) = match tool(&["wl-copy", "xclip"]) {
        Some("wl-copy") => ("wl-copy", &["--type", "image/png"]),
        Some(_) => (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-i"],
        ),
        None => return Err("install wl-clipboard or xclip".into()),
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(png).map_err(|e| e.to_string())?;
    }
    match child.wait() {
        Ok(s) if s.success() => Ok(()),
        _ => Err(format!("{program} didn't take it")),
    }
}

/// Files copied in a file manager (`text/uri-list`).
pub fn clipboard_files() -> Vec<std::path::PathBuf> {
    let Some(out) = clipboard_as("text/uri-list") else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("file://"))
        .map(|p| std::path::PathBuf::from(percent_decode(p)))
        .collect()
}

/// A picture in the clipboard, as PNG.
pub fn clipboard_picture() -> Option<Vec<u8>> {
    clipboard_as("image/png").filter(|d| d.starts_with(b"\x89PNG"))
}

/// The clipboard as `kind`, when it has that.
fn clipboard_as(kind: &str) -> Option<Vec<u8>> {
    let mut cmd = match tool(&["wl-paste", "xclip"])? {
        "wl-paste" => {
            let mut c = Command::new("wl-paste");
            c.args(["--no-newline", "--type", kind]);
            c
        }
        _ => {
            let mut c = Command::new("xclip");
            c.args(["-selection", "clipboard", "-t", kind, "-o"]);
            c
        }
    };
    let out = cmd.stderr(Stdio::null()).output().ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn file_urls_decode() {
    assert_eq!(percent_decode("/a%20b/%D1%84.png"), "/a b/ф.png");
    assert_eq!(percent_decode("/100%"), "/100%");
}

fn open_panel(
    start: &std::path::Path,
    message: &str,
    files: bool,
    on_pick: impl Fn(std::path::PathBuf) + 'static,
) {
    let mut start = start.to_string_lossy().into_owned();
    if !start.ends_with('/') {
        start.push('/');
    }
    let out = match tool(&["zenity", "kdialog"]) {
        Some("zenity") => Command::new("zenity")
            .arg("--file-selection")
            .args((!files).then_some("--directory"))
            .arg(format!("--title={message}"))
            .arg(format!("--filename={start}"))
            .stderr(Stdio::null())
            .output(),
        Some(_) => Command::new("kdialog")
            .args([
                "--title",
                message,
                if files {
                    "--getopenfilename"
                } else {
                    "--getexistingdirectory"
                },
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
    post(&Notice {
        title,
        body,
        ..Notice::default()
    })
}

/// No Dock icon to click.
pub fn on_reopen(_f: impl Fn() + Send + Sync + 'static) {}

/// A notification (the same fields as on macOS): the agent's logo as its
/// icon, the project above what it asks, Allow / Deny buttons.
#[derive(Default)]
pub struct Notice<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub body: &'a str,
    pub target: Option<&'a str>,
    pub choices: bool,
    pub always: bool,
    pub picture: Option<Vec<u8>>,
}

pub const ALLOW: &str = "allow";
pub const DENY: &str = "deny";
pub const ALWAYS: &str = "always";
pub const OPEN: &str = "open";

type NoticeFn = Box<dyn Fn(&str, &str) + Send + Sync>;
static ON_NOTICE: std::sync::OnceLock<NoticeFn> = std::sync::OnceLock::new();

/// Calls `f(action, target)` when a notification is clicked or one of
/// its buttons pressed (notify-send `--action`, `--wait`).
pub fn on_notification(f: impl Fn(&str, &str) + Send + Sync + 'static) {
    let _ = ON_NOTICE.set(Box::new(f));
}

/// notify-send's arguments for `n` (an icon file when it has a picture).
fn notice_args(n: &Notice, icon: Option<&std::path::Path>) -> Vec<String> {
    let mut a = vec![
        "--app-name=Ringmaster".to_string(),
        format!(
            "--icon={}",
            icon.map_or("utilities-terminal".into(), |p| p
                .to_string_lossy()
                .into_owned())
        ),
    ];
    if n.target.is_some() {
        a.push("--action=default=Open".into());
        if n.choices || n.always {
            a.push("--action=allow=Allow".into());
            if n.always {
                a.push("--action=always=Always for These Two".into());
            }
            a.push("--action=deny=Deny".into());
        }
        a.push("--wait".into());
    }
    a.push(n.title.to_string());
    a.push(if n.subtitle.is_empty() {
        n.body.to_string()
    } else {
        format!("{}\n{}", n.subtitle, n.body)
    });
    a
}

/// Posts `n`. A notification about something waits (on a thread) for
/// the button pressed; an older notify-send without `--action` shows it
/// without buttons.
pub fn post(n: &Notice) -> bool {
    if !on_path("notify-send") {
        return false;
    }
    let icon = n.picture.as_ref().and_then(|png| {
        let dir = std::env::temp_dir().join("ringmaster-notices");
        let file = dir.join(format!("{}.png", n.target.unwrap_or("app")));
        (std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&file, png).is_ok())
            .then_some(file)
    });
    let args = notice_args(n, icon.as_deref());
    let Some(target) = n.target.map(String::from) else {
        return Command::new("notify-send")
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    };
    let plain = notice_args(
        &Notice {
            title: n.title,
            subtitle: n.subtitle,
            body: n.body,
            ..Notice::default()
        },
        icon.as_deref(),
    );
    std::thread::spawn(move || {
        let out = Command::new("notify-send")
            .args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let picked = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let action = match picked.as_str() {
                    "default" => OPEN,
                    "allow" => ALLOW,
                    "deny" => DENY,
                    _ => return,
                };
                if let Some(f) = ON_NOTICE.get() {
                    f(action, &target);
                }
            }
            // No --action / --wait (libnotify before 0.7.9): no buttons.
            _ => {
                let _ = Command::new("notify-send")
                    .args(&plain)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    });
    true
}

/// Notifications can't be taken back through notify-send.
pub fn withdraw(_target: &str) {}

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

/// Moves `path` to the desktop Trash with `gio trash` (GLib, present on GNOME,
/// KDE and most desktops).
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    if tool(&["gio"]).is_none() {
        return Err("Moving to the Trash needs gio (GLib)".into());
    }
    let out = Command::new("gio")
        .arg("trash")
        .arg("--")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "gio trash failed".into()
        } else {
            err
        });
    }
    Ok(())
}

/// Plays a sound file without waiting: PipeWire, PulseAudio or ALSA.
pub fn sound_command() -> Option<Command> {
    tool(&["pw-play", "paplay", "aplay"]).map(Command::new)
}

#[cfg(test)]
mod tests {
    #[test]
    fn notices_with_buttons_wait_for_the_choice() {
        let n = Notice {
            title: "Codex",
            subtitle: "api",
            body: "Would you like to run the following command?",
            target: Some("7"),
            choices: true,
            always: false,
            picture: None,
        };
        let a = notice_args(&n, None);
        assert!(a.contains(&"--action=allow=Allow".to_string()));
        assert!(a.contains(&"--action=deny=Deny".to_string()));
        assert!(a.contains(&"--wait".to_string()));
        assert_eq!(
            a.last().unwrap(),
            "api\nWould you like to run the following command?"
        );
        let plain = notice_args(
            &Notice {
                title: "x",
                body: "y",
                ..Notice::default()
            },
            None,
        );
        assert!(
            !plain
                .iter()
                .any(|s| s.starts_with("--action") || s == "--wait")
        );
    }

    use super::*;

    #[test]
    fn finds_programs_on_path() {
        assert!(on_path("sh"));
        assert!(!on_path("no-such-program-ring-test"));
    }
}
