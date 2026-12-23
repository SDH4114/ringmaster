//! Archived workspace settings. Archiving never removes a checkout.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub preset: crate::presets::Preset,
    #[serde(default)]
    pub empty: bool,
}

/// Their folders in the state folder.
pub const ARCHIVED: &str = "archived-spaces";
pub const SLEEPING: &str = "sleeping-spaces";

pub fn dir() -> PathBuf {
    crate::session::state_dir().join(ARCHIVED)
}

/// The same records of spaces that are asleep: they stay in the sidebar.
pub fn sleeping() -> PathBuf {
    crate::session::state_dir().join(SLEEPING)
}

/// The record `id` of `folder`.
pub fn find_in(folder: &Path, id: &str) -> Result<Record, String> {
    let (records, broken) = list_in(folder)?;
    let found = records.into_iter().find(|r| r.id == id);
    found.ok_or_else(|| match broken.iter().find(|b| b.contains(id)) {
        Some(b) => b.clone(),
        None => "its saved tabs are gone".to_string(),
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The archives in `folder`, newest first, and the files that couldn't be
/// read (one bad file must not hide the others).
pub fn list_in(folder: &Path) -> Result<(Vec<Record>, Vec<String>), String> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let mut records = Vec::new();
    let mut broken = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(e) => {
                broken.push(format!("{}: {e}", folder.display()));
                continue;
            }
        };
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let read = || -> Result<Record, String> {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut record: Record = toml::from_str(&text).map_err(|e| e.to_string())?;
            if !valid_id(&record.id)
                || path.file_stem().and_then(|s| s.to_str()) != Some(&record.id)
            {
                return Err("archive ID does not match its filename".into());
            }
            let preset = toml::to_string(&record.preset).map_err(|e| e.to_string())?;
            record.preset = crate::presets::parse(&preset, &record.preset.name)?;
            Ok(record)
        };
        match read() {
            Ok(record) => records.push(record),
            Err(e) => broken.push(format!("{}: {e}", path.display())),
        }
    }
    records.sort_by(|a, b| b.id.cmp(&a.id));
    Ok((records, broken))
}

/// How many archive files the folder holds (not parsed: the sidebar asks
/// this often, the list reads them properly).
pub fn count_in(folder: &Path) -> usize {
    std::fs::read_dir(folder).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("toml"))
            .count()
    })
}

pub fn save_in(
    folder: &Path,
    preset: &crate::presets::Preset,
    empty: bool,
) -> Result<Record, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut preset = preset.clone();
    preset.open_on_launch = false;
    preset.file = PathBuf::new();
    let text = toml::to_string(&preset).map_err(|e| e.to_string())?;
    crate::presets::parse(&text, &preset.name)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let record = Record {
        id: format!(
            "{stamp:032}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ),
        preset,
        empty,
    };
    let target = folder.join(format!("{}.toml", record.id));
    let temp = folder.join(format!("{}.tmp", record.id));
    let bytes = toml::to_string(&record).map_err(|e| e.to_string())?;
    // Presets can carry project environment values: keep them private.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut publish = || -> std::io::Result<()> {
        file.write_all(bytes.as_bytes())?;
        file.sync_all()?;
        // A hard link publishes the complete file atomically without replacing an archive.
        std::fs::hard_link(&temp, &target)
    };
    let result = publish();
    let cleanup = std::fs::remove_file(&temp);
    result.map_err(|e| format!("{}: {e}", target.display()))?;
    cleanup.map_err(|e| format!("{}: {e}", temp.display()))?;
    Ok(record)
}

pub fn remove_in(folder: &Path, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("invalid archive ID".into());
    }
    let path = folder.join(format!("{id}.toml"));
    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_same_named_spaces_without_replacing_them() {
        let dir = std::env::temp_dir().join(format!("ring-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let preset = crate::presets::parse("name = 'task'\ndir = '/project'\nmachine = 'host'\nopen_on_launch = true\n[[tabs]]\npanes = ['echo hello']\n[tabs.layout]\npane = 0\n", "task").unwrap();
        assert_eq!(count_in(&dir), 0);
        let a = save_in(&dir, &preset, true).unwrap();
        let b = save_in(&dir, &preset, false).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!(count_in(&dir), 2);
        assert!(!a.preset.open_on_launch);
        let (records, _) = list_in(&dir).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records.iter().find(|r| r.id == a.id).unwrap(), &a);
        assert_eq!(find_in(&dir, &a.id).unwrap(), a);
        assert!(find_in(&dir, "1-2-3").unwrap_err().contains("gone"));
        assert_eq!(a.preset.machine.as_deref(), Some("host"));
        assert!(a.preset.tabs[0].layout.is_some());
        assert!(remove_in(&dir, "../elsewhere").is_err());
        remove_in(&dir, &a.id).unwrap();
        assert_eq!(list_in(&dir).unwrap(), (vec![b.clone()], vec![]));
        std::fs::write(dir.join("broken.toml"), "broken [").unwrap();
        let (records, broken) = list_in(&dir).unwrap();
        assert_eq!(records, vec![b]);
        assert_eq!(broken.len(), 1);
        assert!(broken[0].contains("broken.toml"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
