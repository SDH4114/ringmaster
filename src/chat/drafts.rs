//! Messages that are being written, a file for each session: a draft
//! outlives the program of its chat (a space put to sleep, a restarted
//! computer).

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::model::Draft;

/// None: the session has no name yet, or one that can't be a file's.
fn path(state: &Path, session: &str) -> Option<PathBuf> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let fits = !session.is_empty() && session.len() <= 128 && session.chars().all(plain);
    fits.then(|| state.join("drafts").join(format!("{session}.json")))
}

/// Nothing written = no file.
pub fn save(state: &Path, session: &str, draft: &Draft) -> std::io::Result<()> {
    let Some(path) = path(state, session) else {
        return Ok(());
    };
    // Which texts of others are in it means nothing to the next program.
    let draft = Draft {
        seen: 0,
        ..draft.clone()
    };
    if draft.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(state.join("drafts"))?;
    let tmp = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec(&draft)?)?;
    fs::rename(&tmp, &path)
}

pub fn load(state: &Path, session: &str) -> Draft {
    path(state, session)
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_kept_until_it_is_sent() {
        let dir = std::env::temp_dir().join(format!("ring-drafts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let draft = Draft {
            text: "half a thought".into(),
            seen: 3,
            ..Draft::default()
        };
        save(&dir, "abc-1", &draft).unwrap();
        let back = load(&dir, "abc-1");
        assert_eq!((back.text.as_str(), back.seen), ("half a thought", 0));
        assert!(load(&dir, "abc-2").is_empty());
        save(&dir, "abc-1", &Draft::default()).unwrap();
        assert!(load(&dir, "abc-1").is_empty());
        assert_eq!(fs::read_dir(dir.join("drafts")).unwrap().count(), 0);
        // Never outside its folder, and nothing for a chat without a session.
        save(&dir, "../up", &draft).unwrap();
        save(&dir, "", &draft).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
