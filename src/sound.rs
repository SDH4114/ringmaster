//! Agent sounds (like Herdr's): a short sound when an agent finishes or
//! needs you while you look elsewhere. macOS system sounds by name
//! ("Glass") or a file path; played with `afplay` (Linux: pw-play,
//! paplay or aplay, freedesktop sound theme) in the background.

use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
const SYSTEM: &str = "/System/Library/Sounds";
#[cfg(target_os = "macos")]
const EXT: &str = "aiff";
/// The freedesktop sound theme (sound-theme-freedesktop on every distro).
#[cfg(not(target_os = "macos"))]
const SYSTEM: &str = "/usr/share/sounds/freedesktop/stereo";
#[cfg(not(target_os = "macos"))]
const EXT: &str = "oga";

/// The file for a sound setting: "" / "off" = none, a path (`~` allowed)
/// as is, else a system sound name.
pub fn resolve(setting: &str) -> Option<PathBuf> {
    let s = setting.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("none") {
        return None;
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return dirs::home_dir().map(|h| h.join(rest));
    }
    if s.contains('/') {
        return Some(PathBuf::from(s));
    }
    let path = Path::new(SYSTEM).join(format!("{s}.{EXT}"));
    // macOS names in a shared config ("Glass") on Linux: the theme's
    // "complete" sound, or the name in lower case if the theme has it.
    if cfg!(not(target_os = "macos")) && !path.is_file() {
        let lower = Path::new(SYSTEM).join(format!("{}.{EXT}", s.to_lowercase()));
        if lower.is_file() {
            return Some(lower);
        }
        return Some(Path::new(SYSTEM).join(format!("complete.{EXT}")));
    }
    Some(path)
}

/// Plays a sound setting without waiting. Missing files are ignored.
pub fn play(setting: &str) {
    let Some(path) = resolve(setting).filter(|p| p.is_file()) else {
        return;
    };
    let Some(mut cmd) = crate::os::sound_command() else {
        return;
    };
    let child = cmd
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        // Reap it so it doesn't linger as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// System sound names, for the settings screen.
pub fn system_sounds() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(SYSTEM)
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension()? != EXT {
                        return None;
                    }
                    Some(p.file_stem()?.to_string_lossy().into_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(target_os = "macos")]
    fn resolves_names_paths_and_off() {
        use super::*;
        assert_eq!(resolve(""), None);
        assert_eq!(resolve("off"), None);
        assert_eq!(
            resolve("Glass"),
            Some(PathBuf::from("/System/Library/Sounds/Glass.aiff"))
        );
        assert_eq!(resolve("/tmp/a.mp3"), Some(PathBuf::from("/tmp/a.mp3")));
        assert!(resolve("~/s.aiff").unwrap().ends_with("s.aiff"));
    }
}
