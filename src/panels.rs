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
    /// One-based line for text search hits only.
    pub line: Option<usize>,
}

/// What Git calls files with conflicts; their mark is `U`.
const UNMERGED: [&str; 7] = ["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

/// A merge or rebase that stopped, or files in conflict without one.
#[derive(Clone, Debug, PartialEq)]
pub struct Stopped {
    pub op: Option<crate::agenttask::GitOp>,
    /// Files with conflicts.
    pub left: usize,
}

impl Stopped {
    pub fn of(top: &Path, rows: &[Row]) -> Option<Stopped> {
        let git = crate::sidebar::git_dir(top);
        let op = git.and_then(|g| crate::agenttask::paused_op(&g));
        let left = rows.iter().filter(|r| r.mark == "U").count();
        (op.is_some() || left > 0).then_some(Stopped { op, left })
    }

    pub fn title(&self) -> String {
        match self.op {
            Some(op) => {
                let name = op.name();
                format!("{}{} stopped", name[..1].to_uppercase(), &name[1..])
            }
            None => "Conflicts".into(),
        }
    }

    pub fn word(&self) -> String {
        match self.left {
            0 => "to continue".into(),
            1 => "1 file".into(),
            n => format!("{n} files"),
        }
    }
}

/// Parses `git status --porcelain=v1 -z` into (code, path) pairs; a rename
/// keeps the new path.
#[cfg(test)]
pub fn parse_status(z: &str) -> Vec<(String, String)> {
    parse_status_bytes(z.as_bytes())
        .into_iter()
        .map(|(mark, path)| (mark, String::from_utf8_lossy(path).into_owned()))
        .collect()
}

/// `parse_status` on Git's raw output: paths stay bytes, so a name that is
/// not UTF-8 still names the real file.
fn parse_status_bytes(z: &[u8]) -> Vec<(String, &[u8])> {
    let mut out = Vec::new();
    let mut parts = z.split(|b| *b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (xy, path) = entry.split_at(3);
        let xy = String::from_utf8_lossy(xy);
        let staged = !xy.starts_with(' ');
        let xy = xy.trim();
        let code = match xy {
            "??" => "??".to_string(),
            _ if UNMERGED.contains(&xy) => "U".to_string(),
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
        let mark = if staged && xy != "??" && !UNMERGED.contains(&xy) {
            format!("{}{}", code, if xy.len() == 1 { "✓" } else { "±" })
        } else {
            code
        };
        out.push((mark, path));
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
    use std::os::unix::ffi::OsStrExt;
    let rows = parse_status_bytes(&out.stdout)
        .into_iter()
        .map(|(code, path)| Row {
            mark: code,
            text: String::from_utf8_lossy(path).into_owned(),
            depth: 0,
            path: top.join(std::ffi::OsStr::from_bytes(path)),
            dir: false,
            line: None,
        })
        .collect();
    Ok((top, rows))
}

/// A repository of a folder that is none itself, in Changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub path: PathBuf,
    /// Changed files.
    pub files: usize,
    pub stopped: Option<Stopped>,
    /// Why Git can't tell.
    pub error: Option<String>,
}

/// The changes of the repositories `repos` in `dir`, each under a heading
/// (a row that is a folder). With `only` one, the others are headings.
pub fn changes_of(dir: &Path, repos: &[PathBuf], only: Option<&Path>) -> (Vec<Repo>, Vec<Row>) {
    let all: Vec<_> = std::thread::scope(|s| {
        let asked: Vec<_> = repos
            .iter()
            .map(|r| s.spawn(move || changes(&dir.join(r))))
            .collect();
        let failed = |_| Err("Git stopped unexpectedly".to_string());
        asked
            .into_iter()
            .map(|t| t.join().unwrap_or_else(failed))
            .collect()
    });
    let (mut out, mut rows) = (Vec::new(), Vec::new());
    for (name, found) in repos.iter().zip(all) {
        let path = dir.join(name);
        let open = only.is_none_or(|o| o == path);
        rows.push(Row {
            mark: if open { "▾" } else { "▸" }.into(),
            text: name.display().to_string(),
            depth: 0,
            path: path.clone(),
            dir: true,
            line: None,
        });
        let (files, error) = match found {
            Ok((_, files)) => (files, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        out.push(Repo {
            stopped: Stopped::of(&path, &files),
            path,
            files: files.len(),
            error,
        });
        if open {
            rows.extend(files.into_iter().map(|r| Row { depth: 1, ..r }));
        }
    }
    (out, rows)
}

/// Why Files can't list `dir`, said so the user can fix it (None: it can).
/// macOS answers "Operation not permitted" for Documents, Desktop and
/// Downloads until the app is allowed in Privacy & Security.
pub fn folder_problem(dir: &Path) -> Option<String> {
    let e = std::fs::read_dir(dir).err()?;
    Some(
        if e.kind() == std::io::ErrorKind::PermissionDenied && cfg!(target_os = "macos") {
            format!(
                "Can't read this folder ({e}). Allow Ringmaster in System Settings → Privacy & Security → Files and Folders"
            )
        } else {
            format!("Can't read this folder ({e})")
        },
    )
}

/// The folder tree under `root`, with `open` folders expanded: folders
/// first, then files, by name; `.git` left out; at most `limit` rows.
pub fn tree(root: &Path, open: &HashSet<PathBuf>, limit: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    walk(root, 0, open, limit, &mut rows);
    rows
}

fn walk(dir: &Path, depth: usize, open: &HashSet<PathBuf>, limit: usize, rows: &mut Vec<Row>) {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) => {
            // An opened folder that can't be read (macOS privacy, modes)
            // says so on its row instead of looking empty.
            if let Some(row) = rows.last_mut().filter(|r| r.path == dir) {
                row.text = format!("{} · can't read ({e})", row.text);
            }
            return;
        }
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
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| natural_name_cmp(&a.1, &b.1)));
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
            line: None,
        });
        if expanded {
            walk(&path, depth + 1, open, limit, rows);
        }
    }
}

fn natural_name_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.as_str(), b.as_str());
    while !x.is_empty() && !y.is_empty() {
        if x.as_bytes()[0].is_ascii_digit() && y.as_bytes()[0].is_ascii_digit() {
            let nx = x.bytes().take_while(u8::is_ascii_digit).count();
            let ny = y.bytes().take_while(u8::is_ascii_digit).count();
            let (dx, dy) = (
                x[..nx].trim_start_matches('0'),
                y[..ny].trim_start_matches('0'),
            );
            let order = dx
                .len()
                .cmp(&dy.len())
                .then_with(|| dx.cmp(dy))
                .then(nx.cmp(&ny));
            if order != Ordering::Equal {
                return order;
            }
            x = &x[nx..];
            y = &y[ny..];
        } else {
            let (cx, cy) = (x.chars().next().unwrap(), y.chars().next().unwrap());
            let order = cx.cmp(&cy);
            if order != Ordering::Equal {
                return order;
            }
            x = &x[cx.len_utf8()..];
            y = &y[cy.len_utf8()..];
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(&b))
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
    fn several_repositories_under_a_heading_each() {
        use crate::taskfolder::tests::{acme, git, put};
        let (_t, a) = acme("changes");
        put(&a, "api/src/main.rs", "fn main() { }\n");
        put(&a, "api/new.rs", "");
        put(&a, "tools/x.sh", "");
        git(&a.join("tools"), &["add", "-A"]);
        let all = crate::taskfolder::repos(&a);
        let said = |rows: &[Row]| -> Vec<String> {
            let row = |r: &Row| format!("{} {} {}", r.depth, r.mark, r.text);
            rows.iter().map(row).collect()
        };
        let (repos, rows) = changes_of(&a, &all, None);
        let files: Vec<usize> = repos.iter().map(|r| r.files).collect();
        assert_eq!(files, [2, 0, 1]);
        let expected = [
            "0 ▾ api",
            "1 M src/main.rs",
            "1 ?? new.rs",
            "0 ▾ packages/web",
            "0 ▾ tools",
            "1 A✓ x.sh",
        ];
        assert_eq!(said(&rows), expected);
        assert_eq!(rows[1].path, a.join("api/src/main.rs"));
        let (repos, rows) = changes_of(&a, &all, Some(&a.join("tools")));
        assert_eq!(repos[0].files, 2, "counted all the same");
        let expected = ["0 ▸ api", "0 ▸ packages/web", "0 ▾ tools", "1 A✓ x.sh"];
        assert_eq!(said(&rows), expected);
        // One that is broken doesn't hide the rest.
        std::fs::remove_dir_all(a.join("api/.git/objects")).unwrap();
        let (repos, rows) = changes_of(&a, &all, None);
        assert!(repos[0].error.is_some() && repos[2].files == 1);
        assert_eq!(rows.len(), 4);
    }

    #[test]
    fn unreadable_folders_say_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ring-unreadable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(folder_problem(&dir), None);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let problem = folder_problem(&dir);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir(&dir);
        // Root reads anything (Linux test image runs as root).
        if unsafe { libc::geteuid() } != 0 {
            assert!(problem.unwrap().starts_with("Can't read this folder"));
        }
        assert!(
            folder_problem(&dir)
                .unwrap()
                .starts_with("Can't read this folder")
        );
    }

    #[test]
    fn an_opened_folder_that_cant_be_read_says_so() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return; // root reads anything
        }
        let root = std::env::temp_dir().join(format!("ring-denied-{}", std::process::id()));
        let shut = root.join("Documents");
        std::fs::create_dir_all(&shut).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let open = HashSet::from([shut.clone()]);
        let rows = tree(&root, &open, 100);
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0].text.starts_with("Documents · can't read ("),
            "{}",
            rows[0].text
        );
    }

    #[test]
    fn names_sort_naturally_without_integer_overflow() {
        let mut names = [
            "file100",
            "file9",
            "file99",
            "file0009",
            "file999999999999999999999999999999999",
        ];
        names.sort_by(|a, b| natural_name_cmp(a, b));
        assert_eq!(
            names,
            [
                "file9",
                "file0009",
                "file99",
                "file100",
                "file999999999999999999999999999999999"
            ]
        );
    }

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
    fn staged_and_partial_changes_are_distinct() {
        assert_eq!(
            parse_status("M  a\0MM b\0 M c\0UU d\0")
                .into_iter()
                .map(|p| p.0)
                .collect::<Vec<_>>(),
            ["M✓", "M±", "M", "U"]
        );
    }

    #[test]
    fn a_stopped_merge_is_named_with_its_files() {
        let all = "UU a\0AA b\0DU c\0UD d\0AU e\0UA f\0DD g\0A  h\0";
        let marks: Vec<String> = parse_status(all).into_iter().map(|p| p.0).collect();
        assert_eq!(marks.iter().filter(|m| *m == "U").count(), 7);
        assert_eq!(marks[7], "A✓");

        let t = crate::conflicts::look::tests::both("panel-stopped");
        let of = || {
            let (top, rows) = changes(&t.0).unwrap();
            Stopped::of(&top, &rows)
        };
        assert_eq!(of(), None);
        let git = |args: &[&str]| crate::worktree::git(&t.0, args);
        assert!(git(&["merge", "-q", "feat/x"]).is_err());
        let s = of().unwrap();
        assert_eq!(
            (s.title().as_str(), s.word().as_str()),
            ("Merge stopped", "4 files")
        );
        git(&["checkout", "-q", "--ours", "a.txt", "pic.bin"]).unwrap();
        git(&["add", "-A"]).unwrap();
        assert_eq!(of().unwrap().word(), "to continue");
        git(&["merge", "--abort"]).unwrap();
        assert_eq!(of(), None);
    }

    #[test]
    fn a_non_utf8_path_keeps_its_bytes_and_the_rest_still_list() {
        let z = b" M bad\xff.txt\0?? ok.txt\0";
        assert_eq!(
            parse_status_bytes(z),
            vec![
                ("M".to_string(), &b"bad\xff.txt"[..]),
                ("??".to_string(), &b"ok.txt"[..]),
            ]
        );
    }

    #[test]
    fn parses_status_with_renames() {
        let z = " M src/a.rs\0A  new.rs\0R  b.rs\0old b.rs\0?? x y.txt\0D  gone.rs\0";
        let s = parse_status(z);
        assert_eq!(
            s,
            vec![
                ("M".into(), "src/a.rs".into()),
                ("A✓".into(), "new.rs".into()),
                ("R✓".into(), "b.rs".into()),
                ("??".into(), "x y.txt".into()),
                ("D✓".into(), "gone.rs".into()),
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
}

/// Search independently of the expanded tree. Dropping the request cancels the walk.
pub fn search_tree(
    root: &Path,
    query: &str,
    hidden: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Row>, String> {
    search(root, query, hidden, false, cancelled)
}

pub fn search_text(
    root: &Path,
    query: &str,
    hidden: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Row>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    search(root, query, hidden, true, cancelled)
}

const MAX_RESULTS: usize = 3000;
const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;

fn read_source(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    // An entry could become a link or fifo between enumeration and open.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_TEXT_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= MAX_TEXT_BYTES as usize && !text.contains('\0')).then_some(text)
}

fn search(
    root: &Path,
    query: &str,
    hidden: bool,
    contents: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<Row>, String> {
    let query = query.to_lowercase();
    let tokens: Vec<_> = query.split_whitespace().collect();
    let mut dirs = vec![root.to_owned()];
    let mut rows = Vec::new();
    'walk: while let Some(dir) = dirs.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if dir == root => return Err(e.to_string()),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if cancelled() {
                return Ok(Vec::new());
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".git" || name == ".DS_Store" || (!hidden && name.starts_with('.')) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if contents
                    && matches!(
                        name.as_ref(),
                        "node_modules"
                            | "target"
                            | "dist"
                            | "build"
                            | "__pycache__"
                            | ".venv"
                            | ".next"
                            | ".cache"
                    )
                {
                    continue;
                }
                dirs.push(path.clone());
            }
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
            if contents {
                if !kind.is_file() {
                    continue;
                }
                let Some(text) = read_source(&path) else {
                    continue;
                };
                for (index, line) in text.lines().enumerate() {
                    if cancelled() {
                        return Ok(Vec::new());
                    }
                    let folded = line.to_lowercase();
                    let Some(pos) = folded.find(&query) else {
                        continue;
                    };
                    let start = folded[..pos].chars().count().saturating_sub(40);
                    let excerpt: String = line.chars().skip(start).take(160).collect();
                    let excerpt = excerpt.trim();
                    let number = index + 1;
                    rows.push((
                        0,
                        Row {
                            mark: " ".into(),
                            text: format!("{relative}:{number}  {excerpt}"),
                            depth: 0,
                            path: path.clone(),
                            dir: false,
                            line: Some(number),
                        },
                    ));
                    if rows.len() == MAX_RESULTS {
                        break 'walk;
                    }
                }
                continue;
            }
            let folded = relative.to_lowercase();
            if !tokens.iter().all(|token| folded.contains(token)) {
                continue;
            }
            let filename = name.to_lowercase();
            let rank = tokens
                .iter()
                .filter(|token| !filename.contains(**token))
                .count();
            rows.push((
                rank,
                Row {
                    mark: if kind.is_dir() { "▸" } else { " " }.into(),
                    text: relative.into_owned(),
                    depth: 0,
                    path,
                    dir: kind.is_dir(),
                    line: None,
                },
            ));
            if rows.len() == MAX_RESULTS {
                break 'walk;
            }
        }
    }
    rows.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| natural_name_cmp(&a.text, &b.text)));
    let rows = rows.into_iter().map(|(_, row)| row).collect();
    Ok(rows)
}

/// Literal paths matter for names like [id].ts and *.rs. Reset only the index.
pub fn change_index(root: &Path, path: &Path, stage: bool) -> Result<(), String> {
    let relative = path.strip_prefix(root).map_err(|_| "Outside this folder")?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || path.is_dir()
    {
        return Err("Select one file".into());
    }
    let out = std::process::Command::new("git")
        .current_dir(root)
        .arg("--literal-pathspecs")
        .arg(if stage { "add" } else { "reset" })
        .arg("--")
        .arg(relative)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().into())
    }
}

#[cfg(test)]
mod file_operations_tests {
    use super::*;
    #[test]
    fn search_closed_folders_without_following_links() {
        let root = std::env::temp_dir().join(format!("ring-find-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::write(root.join("src/ui/App.rs"), "").unwrap();
        std::fs::write(root.join(".app"), "").unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
        let rows = search_tree(&root, "app", false, || false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "src/ui/App.rs");
        assert_eq!(search_tree(&root, "app", true, || false).unwrap().len(), 2);
        assert!(search_tree(&root, "app", true, || true).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn filename_hits_outrank_directory_hits_and_tokens_can_be_reordered() {
        let root = std::env::temp_dir().join(format!("ring-tokens-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/main.rs"), "").unwrap();
        std::fs::write(root.join("zapp.rs"), "").unwrap();
        let rows = search_tree(&root, ".RS  App", false, || false).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
            ["zapp.rs", "app/main.rs"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn literal_text_matches_have_line_numbers_and_skip_non_sources() {
        let root = std::env::temp_dir().join(format!("ring-text-{}", std::process::id()));
        for dir in ["src", "target", "node_modules", ".git", ".hidden"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("file"), "abc\r\n  A.C!\r\n").unwrap();
        }
        std::fs::write(root.join("binary"), "a.c\n\0").unwrap();
        std::fs::write(root.join("large"), "a.c").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("large"))
            .unwrap()
            .set_len(3 * 1024 * 1024)
            .unwrap();
        std::os::unix::fs::symlink(root.join("src/file"), root.join("link")).unwrap();
        let rows = search_text(&root, "a.c", false, || false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].line, Some(2));
        assert!(rows[0].text.starts_with("src/file:2"));
        assert!(rows[0].text.ends_with("A.C!"));
        assert_eq!(search_text(&root, "  a.c", false, || false).unwrap(), rows);
        assert_eq!(search_text(&root, "a.c", true, || false).unwrap().len(), 2);
        assert!(search_text(&root, "", true, || false).unwrap().is_empty());
        std::fs::write(root.join("many"), "a.c\n".repeat(3001)).unwrap();
        assert_eq!(
            search_text(&root, "a.c", false, || false).unwrap().len(),
            3000
        );
        let calls = std::cell::Cell::new(0);
        assert!(
            search_text(&root, "a.c", false, || {
                calls.set(calls.get() + 1);
                calls.get() > 20
            })
            .unwrap()
            .is_empty()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn index_changes_are_literal_and_keep_working_files() {
        let root = std::env::temp_dir().join(format!("ring-index-{}", std::process::id()));
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{:?}", out);
            String::from_utf8(out.stdout).unwrap()
        };
        std::fs::create_dir_all(&root).unwrap();
        git(&["init", "-q"]);
        let path = root.join("*.rs");
        std::fs::write(&path, "one").unwrap();
        std::fs::write(root.join("other.rs"), "two").unwrap();
        change_index(&root, &path, true).unwrap();
        assert_eq!(git(&["ls-files"]), "*.rs\n");
        change_index(&root, &path, false).unwrap();
        assert_eq!(git(&["ls-files"]), "");
        change_index(&root, &path, true).unwrap();
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "init",
        ]);
        std::fs::write(&path, "changed").unwrap();
        change_index(&root, &path, true).unwrap();
        assert_eq!(git(&["diff", "--cached", "--name-only"]), "*.rs\n");
        change_index(&root, &path, false).unwrap();
        assert_eq!(git(&["diff", "--cached", "--name-only"]), "");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "changed");
        assert!(change_index(&root, &root.join(".."), true).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}

pub fn mark_files(files: &mut [Row], changes: &[Row]) {
    let by_path: std::collections::HashMap<_, _> = changes
        .iter()
        .map(|r| (r.path.as_path(), r.mark.as_str()))
        .collect();
    for file in files.iter_mut().filter(|r| !r.dir) {
        let mark = by_path.get(file.path.as_path()).copied().unwrap_or(" ");
        if file.mark != mark {
            mark.clone_into(&mut file.mark);
        }
    }
}

#[cfg(test)]
mod mark_tests {
    use super::*;
    #[test]
    fn marks_match_paths_and_clear_after_commit() {
        let row = |path: &str, mark: &str, dir| Row {
            path: path.into(),
            mark: mark.into(),
            dir,
            text: String::new(),
            line: None,
            depth: 0,
        };
        let mut files = [
            row("/a/b", "▾", true),
            row("/a/b/src.rs", " ", false),
            row("/a/src.rs", " ", false),
        ];
        mark_files(&mut files, &[row("/a/b/src.rs", "M✓", false)]);
        assert_eq!(files[0].mark, "▾");
        assert_eq!(files[1].mark, "M✓");
        assert_eq!(files[2].mark, " ");
        mark_files(&mut files, &[]);
        assert_eq!(files[1].mark, " ");
    }
}
