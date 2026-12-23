//! Spaces as projects (like projects in Codex or Claude Code desktop): the
//! list of spaces is kept in `spaces.toml` next to the session and always
//! written when it changes, so a space outlives its terminals, its window,
//! a relaunch and a crash. Only Close Space removes one. Pure: the window
//! code turns spaces into `Project`s and back.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// Set by the user; None = named after its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub dir: String,
    /// An SSH target: the space's terminals run there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The space preset it was opened from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The record of its tabs while it is asleep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asleep: Option<String>,
    /// Kept first in the sidebar, its worktree out of any cleanup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

impl Project {
    /// Two spaces are the same project when folder and machine match. One
    /// that sleeps is only itself: its tabs are kept nowhere else.
    pub fn same(&self, other: &Project) -> bool {
        self.dir == other.dir && self.machine == other.machine && self.asleep == other.asleep
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "space")]
    spaces: Vec<Project>,
}

/// `spaces.toml` in Ringmaster's state folder (`$RING_STATE_DIR` in tests).
pub fn path() -> PathBuf {
    crate::session::state_dir().join("spaces.toml")
}

/// The saved projects (none when the file is missing or broken).
pub fn load(path: &Path) -> Vec<Project> {
    read(path).unwrap_or_default()
}

/// The same for who must know when the file is broken.
pub fn read(path: &Path) -> Result<Vec<Project>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let file: File = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file.spaces)
}

pub fn save(path: &Path, projects: &[Project]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = toml::to_string(&File {
        spaces: projects.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    // Write then rename: a crash mid-write never leaves half a file.
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// `list` without repeats (the first of the same project wins).
pub fn dedup(list: Vec<Project>) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::new();
    for p in list {
        if !out.iter().any(|q| q.same(&p)) {
            out.push(p);
        }
    }
    out
}

/// The projects of `saved` that none of `open` is.
pub fn missing(saved: &[Project], open: &[Project]) -> Vec<Project> {
    saved
        .iter()
        .filter(|p| !open.iter().any(|o| o.same(p)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(dir: &str, machine: Option<&str>) -> Project {
        Project {
            env: Default::default(),
            name: None,
            dir: dir.into(),
            machine: machine.map(String::from),
            preset: None,
            asleep: None,
            pinned: false,
        }
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("ring-projects-{}", std::process::id()));
        let file = dir.join("spaces.toml");
        assert!(load(&file).is_empty(), "no file: no projects");
        let list = vec![
            Project {
                name: Some("web".into()),
                asleep: Some("1-2-3".into()),
                pinned: true,
                ..p("/code/web", None)
            },
            p("/srv", Some("box")),
        ];
        save(&file, &list).unwrap();
        assert_eq!(load(&file), list);
        // One of before there were pins.
        std::fs::write(&file, "[[space]]\ndir = \"/old\"\n").unwrap();
        assert_eq!(load(&file), [p("/old", None)]);
        std::fs::write(&file, "not toml [").unwrap();
        assert!(load(&file).is_empty(), "a broken file is ignored");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn same_folder_and_machine_is_one_project() {
        let named = Project {
            name: Some("x".into()),
            ..p("/a", None)
        };
        assert!(named.same(&p("/a", None)), "the name doesn't matter");
        assert!(!p("/a", None).same(&p("/a", Some("box"))));
        let list = dedup(vec![named.clone(), p("/a", None), p("/b", None)]);
        assert_eq!(list, [named, p("/b", None)]);
        assert_eq!(
            missing(&[p("/a", None), p("/b", None)], &[p("/a", None)]),
            [p("/b", None)]
        );
    }

    #[test]
    fn a_sleeping_space_is_not_lost_beside_one_of_the_same_folder() {
        let asleep = Project {
            asleep: Some("1-2-3".into()),
            ..p("/a", None)
        };
        let both = vec![p("/a", None), asleep.clone()];
        assert_eq!(dedup(both.clone()), both);
        assert_eq!(missing(&both, &[p("/a", None)]), [asleep]);
    }
}

/// One discovery pass from a parent project. A .git file marks a linked
/// worktree too. Stop at each repository and never follow directory links.
pub fn nested(root: &Path) -> Result<Vec<PathBuf>, String> {
    match nested_within(root, 50_000, usize::MAX)? {
        (repos, true) => Ok(repos),
        _ => Err("Too many entries. Select a smaller folder.".into()),
    }
}

/// The same after at most `most` entries, nearest first, no more than
/// `deep` folders down, and whether nothing was left out for `most`.
pub fn nested_within(
    root: &Path,
    most: usize,
    deep: usize,
) -> Result<(Vec<PathBuf>, bool), String> {
    let mut pending = std::collections::VecDeque::from([(root.to_owned(), 1)]);
    let mut repos = Vec::new();
    let mut visited = 0;
    while let Some((dir, depth)) = pending.pop_front() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if dir == root => return Err(e.to_string()),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > most {
                repos.sort();
                return Ok((repos, false));
            }
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "build" | "dist" | "__pycache__"
                )
            {
                continue;
            }
            let path = entry.path();
            if path
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() || m.is_file())
            {
                repos.push(path);
            } else if depth < deep {
                pending.push_back((path, depth + 1));
            }
        }
    }
    repos.sort();
    Ok((repos, true))
}

#[cfg(test)]
mod nested_tests {
    use super::*;
    #[test]
    fn discovers_sibling_repositories_and_worktrees_only_once() {
        let root = std::env::temp_dir().join(format!("ring-members-{}", std::process::id()));
        for folder in [
            "api/.git",
            "api/sub/.git",
            "packages/web",
            "node_modules/pkg/.git",
            "child/.git",
            ".git",
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("packages/web/.git"), "gitdir: other").unwrap();
        std::os::unix::fs::symlink(root.join("api"), root.join("alias")).unwrap();
        assert_eq!(
            nested(&root).unwrap(),
            vec![
                root.join("api"),
                root.join("child"),
                root.join("packages/web")
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert!(nested(&root).is_err());
    }
}
