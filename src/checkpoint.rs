//! Local status and notes shared by windows and CLI processes for a checkout.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const STATUSES: &[&str] = &["todo", "in-progress", "in-review", "blocked", "completed"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub note: String,
    pub status: String,
}

pub fn get(root: &Path) -> Result<Record, String> {
    update(root, None, None)
}

pub fn update(root: &Path, status: Option<&str>, note: Option<&str>) -> Result<Record, String> {
    access(&crate::session::state_dir(), root, status, note)
}

fn access(
    state: &Path,
    root: &Path,
    status: Option<&str>,
    note: Option<&str>,
) -> Result<Record, String> {
    if let Some(value) = status
        && !value.is_empty()
        && !STATUSES.contains(&value)
    {
        return Err(format!("expected a status from {}", STATUSES.join(", ")));
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    if !root.is_dir() {
        return Err(format!("{} is not a directory", root.display()));
    }
    let path = state.join("checkpoints.json");
    let run = || -> io::Result<Record> {
        // Lock a stable sibling because atomic replacement changes the data inode.
        let writing = status.is_some() || note.is_some();
        let _lock = if writing {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(state)?;
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(state.join("checkpoints.lock"))?;
            lock.lock()?;
            Some(lock)
        } else {
            None
        };
        let mut records: BTreeMap<PathBuf, Record> = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(file) => serde_json::from_reader(io::BufReader::new(file))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        let mut record = records.remove(&root).unwrap_or_default();
        if !writing {
            return Ok(record);
        }
        if let Some(value) = status {
            record.status = value.into()
        }
        if let Some(value) = note {
            record.note = value.into()
        }
        if record != Record::default() {
            records.insert(root, record.clone());
        }
        let data = serde_json::to_vec(&records)?;
        // Writers hold the lock, so a temp file found here was left by a
        // writer that died before renaming it.
        let tmp = state.join(".checkpoints.tmp");
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        if let Err(e) = file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&tmp, &path))
        {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(record)
    };
    run().map_err(|e| format!("{}: {e}", path.display()))
}

const USAGE: &str = "ring checkpoint [--dir DIR] [--status STATUS] [--note TEXT] [--json]";

pub fn cli(args: &[String]) -> i32 {
    match command(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ring checkpoint: {e}");
            1
        }
    }
}

fn command(args: &[String]) -> Result<(), String> {
    let mut args = args.iter().map(String::as_str);
    let (mut dir, mut status, mut note, mut json) = (None, None, None, false);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--dir" => dir = Some(PathBuf::from(value()?)),
            "--status" => status = Some(value()?),
            "--note" => note = Some(value()?),
            "--json" => json = true,
            "-h" | "--help" => {
                println!(
                    "{USAGE}\nStatuses: {}\nUse an empty string to clear a field.",
                    STATUSES.join(", ")
                );
                return Ok(());
            }
            _ => return Err(format!("unknown argument {flag}\n{USAGE}")),
        }
    }
    let root = if let Some(dir) = dir {
        dir
    } else {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        crate::worktree::toplevel(&cwd).unwrap_or(cwd)
    };
    let record = update(&root, status, note)?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&record).map_err(|e| e.to_string())?
        )
    } else {
        println!("Status: {}\nNote: {}", record.status, record.note)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn checkpoints_are_private_and_shared_by_aliases() {
        let dir = std::env::temp_dir().join(format!("ring-checkpoint-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("project");
        let alias = dir.join("alias");
        let state = dir.join("state");
        fs::create_dir(&root).unwrap();
        symlink(&root, &alias).unwrap();
        let run = |folder: &Path, status: Option<&str>, note: Option<&str>| {
            access(&state, folder, status, note)
        };
        assert_eq!(run(&root, None, None).unwrap(), Record::default());
        assert!(!state.exists());
        std::thread::scope(|scope| {
            scope.spawn(|| run(&root, Some("blocked"), None).unwrap());
            scope.spawn(|| run(&alias, None, Some("line 1\n行")).unwrap());
        });
        assert!(run(&root, Some("invalid"), Some("ignored")).is_err());
        let saved = run(&root, None, None).unwrap();
        assert_eq!(saved.status, "blocked");
        assert_eq!(saved.note, "line 1\n行");
        assert_eq!(run(&dir, None, None).unwrap(), Record::default());
        assert_eq!(run(&root, Some(""), None).unwrap().note, saved.note);
        assert_eq!(run(&alias, None, Some("")).unwrap(), Record::default());
        assert_eq!(run(&root, None, None).unwrap(), Record::default());
        assert!(fs::read_dir(&root).unwrap().next().is_none());
        // A temp file left by a writer that died doesn't block later writes.
        fs::write(state.join(".checkpoints.tmp"), "stale").unwrap();
        assert_eq!(run(&root, Some("todo"), None).unwrap().status, "todo");
        assert!(!state.join(".checkpoints.tmp").exists());
        assert_eq!(run(&root, Some(""), None).unwrap(), Record::default());
        let file = state.join("checkpoints.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        fs::write(&file, "broken").unwrap();
        assert!(run(&root, Some("todo"), None).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "broken");
        fs::remove_dir_all(dir).unwrap();
    }
}
