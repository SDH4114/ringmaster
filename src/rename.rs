//! The app used to be called Silk. On the first launch as Ringmaster its
//! folders move to the new names (config, saved spaces and session, the
//! core's socket and caches), and a `silk` link is left where each was, so
//! anything still using an old path (a core started before the rename,
//! terminals it runs, the user's scripts) keeps working. A moved Unix
//! socket keeps serving: clients connect through the new path.

use std::path::{Path, PathBuf};

/// Moves `old` to `new` and links `old` to it. Nothing when `new` exists
/// already, `old` doesn't, or `old` is a link (moved before). Returns
/// whether it moved.
pub fn move_dir(old: &Path, new: &Path) -> Result<bool, String> {
    if std::fs::symlink_metadata(new).is_ok() {
        return Ok(false);
    }
    match std::fs::symlink_metadata(old) {
        Ok(m) if m.is_dir() => {}
        _ => return Ok(false),
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::rename(old, new)
        .map_err(|e| format!("{} -> {}: {e}", old.display(), new.display()))?;
    std::os::unix::fs::symlink(new, old).map_err(|e| format!("{}: {e}", old.display()))?;
    Ok(true)
}

/// Silk's folders and Ringmaster's, with the variable that points the
/// folder elsewhere (tests): set, the real folder is left alone.
fn folders() -> Vec<(&'static str, PathBuf, PathBuf)> {
    let mut out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        let config = home.join(".config");
        out.push((
            "RING_CONFIG_DIR",
            config.join("silk"),
            config.join("ringmaster"),
        ));
    }
    if let Some(data) = dirs::data_dir() {
        out.push(("RING_STATE_DIR", data.join("silk"), data.join("ringmaster")));
    }
    if let Some(cache) = dirs::cache_dir() {
        out.push(("RING_SOCKET", cache.join("silk"), cache.join("ringmaster")));
    }
    out
}

/// Moves every Silk folder not moved yet (at launch, before anything reads
/// them). Problems are printed, never fatal: the app then starts fresh.
pub fn migrate() {
    for (var, old, new) in folders() {
        if std::env::var_os(var).is_some_and(|v| !v.is_empty()) {
            continue;
        }
        match move_dir(&old, &new) {
            Ok(true) => eprintln!("ring: moved {} to {}", old.display(), new.display()),
            Ok(false) => {}
            Err(e) => eprintln!("ring: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_once_and_leaves_a_link() {
        let root = std::env::temp_dir().join(format!("ring-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (old, new) = (root.join("silk"), root.join("sub").join("ringmaster"));
        assert!(!move_dir(&old, &new).unwrap(), "nothing to move");
        std::fs::create_dir_all(old.join("themes")).unwrap();
        std::fs::write(old.join("config.toml"), "theme = \"silk\"").unwrap();
        assert!(move_dir(&old, &new).unwrap());
        assert_eq!(
            std::fs::read_to_string(new.join("config.toml")).unwrap(),
            "theme = \"silk\""
        );
        assert!(new.join("themes").is_dir());
        // The old path still works, through the link.
        assert!(std::fs::symlink_metadata(&old).unwrap().is_symlink());
        assert!(old.join("config.toml").exists());
        assert!(!move_dir(&old, &new).unwrap(), "only once");
        // A Ringmaster folder that exists already is never replaced.
        let other = root.join("silk2");
        std::fs::create_dir_all(&other).unwrap();
        assert!(!move_dir(&other, &new).unwrap());
        assert!(other.is_dir());
        let _ = std::fs::remove_dir_all(root);
    }
}
