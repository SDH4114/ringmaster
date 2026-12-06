//! Side panels on the right (like herdr-app's Changes and Files): what
//! git says changed in the space's repo, and a folder tree. Pure data;
//! main.rs refreshes it and chrome.rs draws it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Changes,
    Files,
}

/// One line of the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Status code (`M`, `A`, `D`, `R`, `??`) or a tree mark (`▸`, `▾`).
    pub mark: String,
    pub text: String,
    pub depth: usize,
    pub path: PathBuf,
    pub dir: bool,
}

/// Parses `git status --porcelain=v1 -z` into (code, path) pairs; a rename
/// keeps the new path.
pub fn parse_status(z: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut parts = z.split('\0').filter(|s| !s.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (xy, path) = entry.split_at(3);
        let xy = xy.trim();
        let code = match xy {
            "??" => "??".to_string(),
            _ => {
                // Index status if staged, else the worktree's.
                let mut c = xy.chars().filter(|c| *c != ' ');
                c.next().map(String::from).unwrap_or_default()
            }
        };
        if xy.starts_with('R') || xy.starts_with('C') {
            // -z puts the old path in the next field.
            parts.next();
        }
        out.push((code, path.to_string()));
    }
    out
}

/// The changed files of the repo at `dir` (paths relative to its top).
pub fn changes(dir: &Path) -> Result<(PathBuf, Vec<Row>), String> {
    let top = crate::worktree::toplevel(dir)?;
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&top)
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let rows = parse_status(&text)
        .into_iter()
        .map(|(code, path)| Row {
            mark: code,
            text: path.clone(),
            depth: 0,
            path: top.join(&path),
            dir: false,
        })
        .collect();
    Ok((top, rows))
}

/// The folder tree under `root`, with `open` folders expanded: folders
/// first, then files, by name; `.git` left out; at most `limit` rows.
pub fn tree(root: &Path, open: &HashSet<PathBuf>, limit: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    walk(root, 0, open, limit, &mut rows);
    rows
}

fn walk(dir: &Path, depth: usize, open: &HashSet<PathBuf>, limit: usize, rows: &mut Vec<Row>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(bool, String, PathBuf)> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".DS_Store" {
                return None;
            }
            let dir = e.file_type().ok()?.is_dir();
            Some((dir, name, e.path()))
        })
        .collect();
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    for (is_dir, name, path) in entries {
        if rows.len() >= limit {
            return;
        }
        let expanded = is_dir && open.contains(&path);
        rows.push(Row {
            mark: if !is_dir {
                " ".into()
            } else if expanded {
                "▾".into()
            } else {
                "▸".into()
            },
            text: name,
            depth,
            path: path.clone(),
            dir: is_dir,
        });
        if expanded {
            walk(&path, depth + 1, open, limit, rows);
        }
    }
}

/// The shell command that shows a row: a change as its diff (a new file
/// as itself), a file in `less`.
pub fn preview_command(kind: Kind, row: &Row) -> String {
    let q = shell_quote(&row.path.to_string_lossy());
    match (kind, row.mark.as_str()) {
        (Kind::Changes, "??") | (Kind::Files, _) => format!("less -R -- {q}"),
        (Kind::Changes, _) => format!("git -c color.ui=always diff HEAD -- {q} | less -R"),
    }
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// What a file dropped on a terminal types (like Terminal.app): its path
/// with shell characters escaped by a backslash, then a space, so several
/// drops make a list and agents (Claude Code, Codex) see a path.
pub fn drop_text(path: &Path) -> String {
    let mut out = String::new();
    for c in path.to_string_lossy().chars() {
        if c.is_whitespace() || "\\'\"`$&|;<>()[]{}*?!#~^,=%".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(' ');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_are_escaped() {
        assert_eq!(drop_text(Path::new("/a/b.rs")), "/a/b.rs ");
        assert_eq!(
            drop_text(Path::new("/My Files/it's (1).png")),
            "/My\\ Files/it\\'s\\ \\(1\\).png "
        );
        assert_eq!(drop_text(Path::new("/x/$HOME&")), "/x/\\$HOME\\& ");
    }

    #[test]
    fn parses_status_with_renames() {
        let z = " M src/a.rs\0A  new.rs\0R  b.rs\0old b.rs\0?? x y.txt\0D  gone.rs\0";
        let s = parse_status(z);
        assert_eq!(
            s,
            vec![
                ("M".into(), "src/a.rs".into()),
                ("A".into(), "new.rs".into()),
                ("R".into(), "b.rs".into()),
                ("??".into(), "x y.txt".into()),
                ("D".into(), "gone.rs".into()),
            ]
        );
    }

    #[test]
    fn tree_lists_folders_first_and_expands() {
        let dir = std::env::temp_dir().join(format!("ring-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src/deep")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("b.txt"), "").unwrap();
        std::fs::write(dir.join("A.txt"), "").unwrap();
        std::fs::write(dir.join("src/main.rs"), "").unwrap();
        let mut open = HashSet::new();
        let names = |rows: &[Row]| rows.iter().map(|r| r.text.clone()).collect::<Vec<_>>();
        let rows = tree(&dir, &open, 100);
        assert_eq!(names(&rows), ["src", "A.txt", "b.txt"]);
        assert_eq!(rows[0].mark, "▸");
        open.insert(dir.join("src"));
        let rows = tree(&dir, &open, 100);
        assert_eq!(names(&rows), ["src", "deep", "main.rs", "A.txt", "b.txt"]);
        assert_eq!(rows[1].depth, 1);
        assert_eq!(rows[0].mark, "▾");
        assert_eq!(tree(&dir, &open, 2).len(), 2, "limit");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn previews_quote_paths() {
        let row = Row {
            mark: "M".into(),
            text: "it's.rs".into(),
            depth: 0,
            path: PathBuf::from("/r/it's.rs"),
            dir: false,
        };
        assert_eq!(
            preview_command(Kind::Changes, &row),
            "git -c color.ui=always diff HEAD -- '/r/it'\\''s.rs' | less -R"
        );
        assert_eq!(
            preview_command(Kind::Files, &row),
            "less -R -- '/r/it'\\''s.rs'"
        );
    }
}
