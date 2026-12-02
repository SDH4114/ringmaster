//! Spaces as projects (like projects in Codex or Claude Code desktop): the
//! list of spaces is kept in `spaces.toml` next to the session and always
//! written when it changes, so a space outlives its terminals, its window,
//! a relaunch and a crash. Only Close Space removes one. Pure: the window
//! code turns spaces into `Project`s and back.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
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
}

impl Project {
    /// Two spaces are the same project when folder and machine match.
    pub fn same(&self, other: &Project) -> bool {
        self.dir == other.dir && self.machine == other.machine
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
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str::<File>(&t).ok())
        .map(|f| f.spaces)
        .unwrap_or_default()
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
            name: None,
            dir: dir.into(),
            machine: machine.map(String::from),
            preset: None,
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
                ..p("/code/web", None)
            },
            p("/srv", Some("box")),
        ];
        save(&file, &list).unwrap();
        assert_eq!(load(&file), list);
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
}
