//! Files navigation is independent from a terminal's working directory.
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Browser {
    pub history: Vec<PathBuf>,
    pub at: usize,
    pub filter: String,
    pub text_search: bool,
    pub hidden: bool,
}
impl Browser {
    pub fn current(&self) -> Option<&Path> {
        self.history.get(self.at).map(PathBuf::as_path)
    }
    pub fn visit(&mut self, path: &Path) -> Result<(), String> {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !path.is_dir() {
            return Err("Choose a directory".into());
        }
        if self.current() == Some(path.as_path()) {
            return Ok(());
        }
        self.history.truncate(if self.history.is_empty() {
            0
        } else {
            self.at + 1
        });
        self.filter.clear();
        self.history.push(path);
        self.at = self.history.len() - 1;
        Ok(())
    }
    pub fn back(&mut self) {
        self.filter.clear();
        self.at = self.at.saturating_sub(1);
    }
    pub fn forward(&mut self) {
        self.filter.clear();
        self.at = (self.at + 1).min(self.history.len().saturating_sub(1));
    }
}
pub fn child(root: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err("Enter a single file or folder name".into());
    }
    Ok(root.join(name))
}
pub fn create(root: &Path, name: &str, directory: bool) -> Result<(), String> {
    let path = child(root, name)?;
    if directory {
        std::fs::create_dir(path).map_err(|e| e.to_string())
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Refuse replacement atomically, even if an agent creates the target during the rename.
pub fn rename(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: the C strings stay alive for the call; flags forbid replacing the destination.
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL)
        }
        #[cfg(not(target_os = "macos"))]
        {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}
pub fn duplicate_path(from: &Path) -> Result<PathBuf, String> {
    let dir = from.symlink_metadata().map_err(|e| e.to_string())?.is_dir();
    let stem = if dir {
        from.file_name()
    } else {
        from.file_stem()
    }
    .ok_or("Choose a file or folder")?;
    for n in 1u64.. {
        let mut name = stem.to_owned();
        name.push(" copy");
        if n > 1 {
            name.push(format!(" {n}"));
        }
        if !dir && let Some(ext) = from.extension() {
            name.push(".");
            name.push(ext);
        }
        let candidate = from.with_file_name(name);
        match candidate.symlink_metadata() {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No available copy name".into())
}

// Let the filesystem reject cross-device moves instead of risking a partial deletion.
pub fn move_to(from: &Path, to: &Path) -> Result<(), String> {
    rename(from, to)
}

pub fn copy_to(from: &Path, to: &Path) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = to.parent().ok_or("Choose a destination")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let parent = parent.canonicalize().map_err(|e| e.to_string())?;
    let dest = parent.join(to.file_name().ok_or("Choose a destination name")?);
    if dest.symlink_metadata().is_ok() {
        return Err("Destination already exists".into());
    }
    if from.symlink_metadata().map_err(|e| e.to_string())?.is_dir()
        && parent.starts_with(from.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("Cannot copy a folder into itself".into());
    }
    // Stage beside the destination so the final exclusive rename is atomic.
    let stage = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".ring-copy-{}-{id}", std::process::id()));
        if path == dest {
            continue;
        }
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    };
    let item = stage.join("item");
    // Folders stay writable while staged (a read-only folder can't be moved
    // to another parent or cleaned up); their modes are set once in place.
    let mut folders = Vec::new();
    let result = stage
        .symlink_metadata()
        .and_then(|m| copy_entry(from, &item, (m.dev(), m.ino()), &mut folders))
        .map_err(|e| e.to_string())
        .and_then(|()| rename(&item, &dest))
        .and_then(|()| {
            for (path, mode) in folders.iter().rev() {
                let path = dest.join(path.strip_prefix(&item).unwrap_or(path));
                fs::set_permissions(&path, fs::Permissions::from_mode(*mode))
                    .map_err(|e| format!("Copied, but {}: {e}", path.display()))?;
            }
            Ok(())
        });
    if let Err(e) = fs::remove_dir_all(&stage) {
        return Err(format!(
            "{}; could not clean up {}: {e}",
            result.err().unwrap_or_else(|| "Copied".into()),
            stage.display()
        ));
    }
    result
}

fn copy_entry(
    from: &Path,
    to: &Path,
    stage: (u64, u64),
    folders: &mut Vec<(PathBuf, u32)>,
) -> io::Result<()> {
    let meta = from.symlink_metadata()?;
    if meta.is_dir() {
        // A bind mount can alias our staging directory even after canonicalization.
        if (meta.dev(), meta.ino()) == stage {
            return Err(io::Error::other("Cannot copy a folder into itself"));
        }
        fs::DirBuilder::new().mode(0o700).create(to)?;
        folders.push((to.to_owned(), meta.mode() & 0o777));
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_entry(&entry.path(), &to.join(entry.file_name()), stage, folders)?;
        }
        return Ok(());
    } else if meta.is_file() {
        let mut input = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(from)?;
        if !input.metadata()?.is_file() {
            return Err(io::Error::other("Source file changed during copy"));
        }
        // Owner-only until the source's mode is set below.
        let mut output = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to)?;
        io::copy(&mut input, &mut output)?;
    } else if meta.file_type().is_symlink() {
        // Like Finder and `cp -R`: the link itself, with its target text as
        // is; it is never followed, so nothing outside the source is read.
        // A link has no mode of its own to set (chmod would follow it).
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
    } else {
        return Err(io::Error::other(format!(
            "Cannot copy special file {}",
            from.display()
        )));
    }
    fs::set_permissions(to, fs::Permissions::from_mode(meta.mode() & 0o777))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn copy_and_move_preserve_contents_and_never_replace() {
        let root = std::env::temp_dir().join(format!("ring-transfer-{}", std::process::id()));
        let source = root.join("folder.v1");
        fs::create_dir_all(source.join("empty")).unwrap();
        let file = source.join("notes.txt");
        fs::write(&file, "original").unwrap();
        let dest = duplicate_path(&source).unwrap();
        assert_eq!(dest, root.join("folder.v1 copy"));
        copy_to(&source, &dest).unwrap();
        assert!(dest.join("empty").is_dir());
        let copied = dest.join("notes.txt");
        assert_eq!(fs::read_to_string(&copied).unwrap(), "original");
        fs::write(&copied, "changed").unwrap();
        assert!(copy_to(&file, &copied).is_err());
        assert!(move_to(&file, &copied).is_err());
        assert_eq!(fs::read_to_string(&copied).unwrap(), "changed");
        symlink("missing", source.join("notes copy.txt")).unwrap();
        let duplicate = duplicate_path(&file).unwrap();
        assert_eq!(duplicate, source.join("notes copy 2.txt"));
        copy_to(&file, &duplicate).unwrap();
        move_to(&duplicate, &root.join("moved")).unwrap();
        assert!(!duplicate.exists());
        assert_eq!(fs::read_to_string(root.join("moved")).unwrap(), "original");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_recursive_alias_links_and_special_files_without_partial_output() {
        let root = std::env::temp_dir().join(format!("ring-refuse-{}", std::process::id()));
        let source = root.join("tree");
        fs::create_dir_all(source.join("nested")).unwrap();
        let alias = root.join("alias");
        symlink(source.join("nested"), &alias).unwrap();
        assert!(copy_to(&source, &alias.join("copy")).is_err());
        assert!(move_to(&source, &alias.join("move")).is_err());
        let dest = root.join("copy");
        let socket = source.join("socket");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(copy_to(&socket, &dest).is_err());
        assert!(copy_to(&source, &dest).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(alias).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn read_only_folders_copy_and_failed_copies_leave_no_staging() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ring-readonly-{}", std::process::id()));
        let source = root.join("src");
        let locked = source.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("f"), "x").unwrap();
        let mode = |p: &Path, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        mode(&locked, 0o555);
        copy_to(&locked, &root.join("locked copy")).unwrap();
        assert_eq!(fs::read_to_string(root.join("locked copy/f")).unwrap(), "x");
        let kept = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(kept(root.join("locked copy")), 0o555);
        mode(&source, 0o555);
        let copied = copy_to(&source, &root.join("src copy"));
        // A failure after a read-only folder was staged must still clean up.
        mode(&source, 0o755);
        let _socket = std::os::unix::net::UnixListener::bind(source.join("zz-socket")).unwrap();
        let failed = copy_to(&source, &root.join("failed"));
        let names: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        for p in [
            root.join("locked copy"),
            root.join("src copy"),
            root.join("src copy/locked"),
            locked.clone(),
        ] {
            if p.exists() {
                mode(&p, 0o755);
            }
        }
        copied.unwrap();
        assert!(failed.is_err());
        assert!(!root.join("failed").exists());
        assert!(
            !names.iter().any(|n| n.starts_with(".ring-copy")),
            "{names:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn links_are_copied_as_links_and_never_followed() {
        let root = std::env::temp_dir().join(format!("ring-links-{}", std::process::id()));
        let source = root.join("app ü");
        let outside = root.join("outside");
        fs::create_dir_all(source.join("node_modules/.bin")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(source.join("tool.js"), "run").unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        symlink("../../tool.js", source.join("node_modules/.bin/tool")).unwrap();
        symlink(&outside, source.join("out")).unwrap();
        symlink("missing", source.join("dangling")).unwrap();
        let dest = root.join("app copy");
        copy_to(&source, &dest).unwrap();
        let link = dest.join("node_modules/.bin/tool");
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("../../tool.js"));
        assert_eq!(fs::read_to_string(&link).unwrap(), "run");
        assert_eq!(fs::read_link(dest.join("out")).unwrap(), outside);
        assert!(
            dest.join("dangling")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        // Nothing was copied out of the folder the link points to.
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        let single = root.join("tool link");
        copy_to(&source.join("node_modules/.bin/tool"), &single).unwrap();
        assert!(single.symlink_metadata().unwrap().is_symlink());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_never_replaces_an_existing_entry() {
        let root = std::env::temp_dir().join(format!("ring-file-rename-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let from = root.join("source");
        let to = root.join("destination");
        std::fs::write(&from, "source").unwrap();
        std::fs::write(&to, "destination").unwrap();
        assert!(rename(&from, &to).is_err());
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "source");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "destination");
        let free = root.join("free");
        rename(&from, &free).unwrap();
        assert_eq!(std::fs::read_to_string(&free).unwrap(), "source");
        assert!(!from.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rejects_invalid_names() {
        for name in ["", ".", "..", "a/b", "a\\b", "bad\0name"] {
            assert!(child(Path::new("/tmp"), name).is_err());
        }
        assert_eq!(
            child(Path::new("/tmp"), "hello world.rs").unwrap(),
            Path::new("/tmp/hello world.rs")
        );
    }
    #[test]
    fn visiting_after_back_discards_forward_history() {
        let root =
            std::env::temp_dir().join(format!("ring-browser-history-{}", std::process::id()));
        for name in ["a", "b"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        let mut browser = Browser::default();
        browser.visit(&root).unwrap();
        browser.visit(&root.join("a")).unwrap();
        browser.back();
        browser.visit(&root.join("b")).unwrap();
        browser.forward();
        assert!(browser.current().unwrap().ends_with("b"));
        assert_eq!(browser.history.len(), 2);
        assert!(browser.visit(&root.join("missing")).is_err());
        assert_eq!(browser.history.len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn history_and_safe_creation() {
        let root = std::env::temp_dir().join(format!("ring-browser-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a")).unwrap();
        let mut b = Browser::default();
        b.visit(&root).unwrap();
        b.visit(&root.join("a")).unwrap();
        b.back();
        assert_eq!(b.current(), Some(root.canonicalize().unwrap().as_path()));
        b.visit(&root).unwrap();
        b.forward();
        assert!(b.current().unwrap().ends_with("a"));
        create(&root, "file", false).unwrap();
        assert!(create(&root, "file", false).is_err());
        assert!(create(&root, "../escape", false).is_err());
        assert!(b.visit(&root.join("file")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
