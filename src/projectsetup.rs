//! Optional `ringmaster.toml` [workspace] configuration. Callers obtain trust before preparing or running it.
//!
//! ```toml
//! [workspace]
//! copy_files = [".env"]
//! shared_dirs = ["node_modules"]
//! setup = "npm run prepare"
//! teardown = "docker compose down"
//! folder_sets = [["web", "docs"], ["server"]]
//! [workspace.env]
//! APP_MODE = "development"
//! ```

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub env: BTreeMap<String, String>,
    pub copy_files: Vec<String>,
    pub shared_dirs: Vec<String>,
    pub setup: Option<String>,
    /// Runs in a worktree before it is deleted.
    pub teardown: Option<String>,
    /// What New Worktree offers under "Only folders".
    pub folder_sets: Vec<Vec<String>>,
    /// In a folder with several repositories: the branch each starts from
    /// (`web = "origin/develop"`).
    pub start_from: BTreeMap<String, String>,
}

/// What `worktree_teardown` may say.
pub const TEARDOWN: [&str; 3] = ["ask", "run", "skip"];

/// A project's teardown script.
#[derive(Clone, Debug, PartialEq)]
pub struct Teardown {
    pub command: String,
    pub env: BTreeMap<String, String>,
}

/// That of the repository with its main checkout at `repo`: what a worktree
/// says itself may be an agent's doing.
pub fn teardown_of(repo: &Path) -> Result<Option<Teardown>, String> {
    Ok(load(repo)?.and_then(|c| c.teardown()))
}

impl Teardown {
    /// Runs it in the checkout `tree`. `path` as in `run_setup`.
    pub fn run(&self, repo: &Path, tree: &Path, path: Option<&str>) -> Result<(), String> {
        let env = &self.env;
        Script {
            what: "teardown",
            command: &self.command,
            source: repo,
            dest: tree,
            name: None,
            env,
            path,
            limit: TEARDOWN_TIMEOUT,
        }
        .run()
    }
}

impl Config {
    pub fn teardown(self) -> Option<Teardown> {
        let command = self.teardown.filter(|t| !t.trim().is_empty())?;
        let env = self.env;
        Some(Teardown { command, env })
    }

    pub fn is_empty(&self) -> bool {
        self.env.is_empty()
            && self.copy_files.is_empty()
            && self.shared_dirs.is_empty()
            && self.setup.as_ref().is_none_or(|s| s.trim().is_empty())
    }

    /// What the trust question shows: every name and path it would use, so
    /// a variable like `LD_PRELOAD` can't hide behind a count.
    pub fn trust_summary(&self) -> String {
        // Paths are cut after `cap`; variable names never are.
        fn list(items: &mut dyn Iterator<Item = &String>, cap: usize) -> String {
            let items: Vec<&str> = items.map(String::as_str).collect();
            if items.is_empty() {
                return "none".into();
            }
            let mut text = items[..items.len().min(cap)].join(", ");
            if items.len() > cap {
                text.push_str(&format!(" and {} more", items.len() - cap));
            }
            text
        }
        let teardown = self.teardown.as_deref().filter(|t| !t.trim().is_empty());
        let teardown = teardown.map(|t| format!("\nTeardown: {t}"));
        format!(
            "Environment: {}\nCopied: {}\nShared: {}\nSetup: {}{}",
            list(&mut self.env.keys(), usize::MAX),
            list(&mut self.copy_files.iter(), 12),
            list(&mut self.shared_dirs.iter(), 12),
            self.setup.as_deref().unwrap_or("none"),
            teardown.unwrap_or_default(),
        )
    }
}

pub fn load(project: &Path) -> Result<Option<Config>, String> {
    Ok(load_text(project)?.and_then(|(_, c)| c))
}

/// The setup of `project` and what its file says, to be sure later that a
/// person approved just this. None: there is nothing to approve.
pub fn to_approve(project: &Path) -> Result<Option<(String, Config)>, String> {
    Ok(hashed(project)?.filter(|(_, c)| !c.is_empty()))
}

/// The same, also when it has only a teardown.
pub fn hashed(project: &Path) -> Result<Option<(String, Config)>, String> {
    let Some((text, Some(config))) = load_text(project)? else {
        return Ok(None);
    };
    use std::io::Write;
    use std::process::{Command, Stdio};
    // Git is there where worktrees are made, and its hash can't be met by
    // another text on purpose.
    let mut git = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    if let Some(mut to) = git.stdin.take() {
        to.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = git.wait_with_output().map_err(|e| e.to_string())?;
    let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || hash.is_empty() {
        return Err("git hash-object failed".into());
    }
    Ok(Some((hash, config)))
}

fn load_text(project: &Path) -> Result<Option<(String, Option<Config>)>, String> {
    let file = project.join("ringmaster.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    #[derive(Deserialize)]
    struct Document {
        workspace: Option<Config>,
    }
    let document: Document =
        toml::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    if let Some(c) = &document.workspace {
        for key in c.env.keys() {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                return Err(format!("invalid environment variable {key:?}"));
            }
        }
    }
    Ok(Some((text, document.workspace)))
}

fn relative(text: &str) -> Result<PathBuf, String> {
    let p = Path::new(text);
    if text.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("expected a relative path without ..: {text}"));
    }
    Ok(p.into())
}

fn validate_tree(path: &Path, root: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.file_type().is_symlink()
        || !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(root)
    {
        return Err(format!(
            "symlinks are not allowed in copied/shared paths: {}",
            path.display()
        ));
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            validate_tree(&entry.map_err(|e| e.to_string())?.path(), root)?;
        }
    } else if !meta.is_file() {
        return Err(format!("unsupported file: {}", path.display()));
    }
    Ok(())
}

/// `created` turns true once `dest` itself was made (exclusively), so a
/// caller cleans up only what this copy created.
fn copy_tree(source: &Path, dest: &Path, created: &mut bool) -> Result<(), String> {
    if source.is_dir() {
        std::fs::create_dir(dest).map_err(|e| e.to_string())?;
        *created = true;
        for entry in std::fs::read_dir(source).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()), &mut true)?;
        }
    } else {
        use std::os::unix::fs::OpenOptionsExt;
        let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
        // Owner-only while it's written (a copied .env must never be
        // readable by others); the source's mode is set after.
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest)
            .map_err(|e| e.to_string())?;
        *created = true;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        std::fs::set_permissions(
            dest,
            std::fs::metadata(source)
                .map_err(|e| e.to_string())?
                .permissions(),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Copies and links the configured paths into the new checkout. Returns the
/// shared folders skipped because the source doesn't have them yet (say
/// `node_modules` before the first install). Everything is checked before
/// anything is written, and a failure part way removes what this call made,
/// so a retry starts clean.
pub fn prepare(source: &Path, dest: &Path, cfg: &Config) -> Result<Vec<String>, String> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let dest = dest.canonicalize().map_err(|e| e.to_string())?;
    let mut paths: Vec<(PathBuf, bool)> = Vec::new();
    let mut skipped = Vec::new();
    for (entries, shared) in [(&cfg.copy_files, false), (&cfg.shared_dirs, true)] {
        for entry in entries {
            let p = relative(entry)?;
            if paths
                .iter()
                .any(|(other, _)| p.starts_with(other) || other.starts_with(&p))
            {
                return Err(format!("overlapping setup paths: {entry}"));
            }
            let src = source.join(&p);
            if shared
                && std::fs::symlink_metadata(&src)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                skipped.push(entry.clone());
                continue;
            }
            // Check every ancestor, not just the final entry.
            let mut ancestor = source.clone();
            for component in p.components() {
                ancestor.push(component.as_os_str());
                if std::fs::symlink_metadata(&ancestor)
                    .map_err(|e| e.to_string())?
                    .file_type()
                    .is_symlink()
                {
                    return Err(format!("symlink in source path: {entry}"));
                }
            }
            if !shared {
                validate_tree(&src, &source)?;
            }
            if shared && !src.is_dir() {
                return Err(format!("shared path is not a directory: {entry}"));
            }
            let target = dest.join(&p);
            if std::fs::symlink_metadata(&target).is_ok() {
                return Err(format!("destination already exists: {entry}"));
            }
            let mut parent = target.parent();
            while let Some(dir) = parent {
                if dir == dest {
                    break;
                }
                if let Ok(meta) = std::fs::symlink_metadata(dir)
                    && (!meta.is_dir() || meta.file_type().is_symlink())
                {
                    return Err(format!("unsafe destination parent: {}", dir.display()));
                }
                parent = dir.parent();
            }
            paths.push((p, shared));
        }
    }
    let mut made: Vec<PathBuf> = Vec::new();
    for (p, shared) in paths {
        let target = dest.join(&p);
        let mut created = false;
        let result = std::fs::create_dir_all(target.parent().unwrap())
            .map_err(|e| e.to_string())
            .and_then(|()| {
                if shared {
                    std::os::unix::fs::symlink(source.join(&p), &target).map_err(|e| e.to_string())
                } else {
                    copy_tree(&source.join(&p), &target, &mut created)
                }
            });
        if let Err(e) = result {
            if created {
                made.push(target);
            }
            for path in made.iter().rev() {
                let meta = std::fs::symlink_metadata(path);
                let _ = if meta.is_ok_and(|m| m.is_dir()) {
                    std::fs::remove_dir_all(path)
                } else {
                    std::fs::remove_file(path)
                };
            }
            return Err(format!("{}: {e}", p.display()));
        }
        made.push(target);
    }
    Ok(skipped)
}

/// How long a setup command may run before it is stopped.
pub const SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
pub const TEARDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// Bytes of each output stream kept for the error message (the end).
const OUTPUT_TAIL: usize = 16 * 1024;

/// Runs the setup command in the new checkout `dest`, made from `source`
/// for the space `name`. Besides `[workspace.env]` it gets
/// RING_ROOT_PATH (the source checkout), RING_WORKTREE_PATH and
/// RING_WORKSPACE_NAME; those three win over the file's values. `path`
/// replaces PATH (the login shell's, for an app started from the Dock);
/// a PATH in `[workspace.env]` still wins.
pub fn run_setup(
    source: &Path,
    dest: &Path,
    name: &str,
    cfg: &Config,
    path: Option<&str>,
) -> Result<(), String> {
    run_setup_within(source, dest, name, cfg, path, SETUP_TIMEOUT)
}

fn run_setup_within(
    source: &Path,
    dest: &Path,
    name: &str,
    cfg: &Config,
    path: Option<&str>,
    limit: std::time::Duration,
) -> Result<(), String> {
    let Some(command) = cfg.setup.as_ref().filter(|s| !s.trim().is_empty()) else {
        return Ok(());
    };
    let env = &cfg.env;
    Script {
        what: "setup",
        command,
        source,
        dest,
        name: Some(name),
        env,
        path,
        limit,
    }
    .run()
}

/// A command of the project for the checkout `dest`.
struct Script<'a> {
    what: &'a str,
    command: &'a str,
    source: &'a Path,
    dest: &'a Path,
    name: Option<&'a str>,
    env: &'a BTreeMap<String, String>,
    path: Option<&'a str>,
    limit: std::time::Duration,
}

impl Script<'_> {
    fn run(&self) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let (what, limit) = (self.what, self.limit);
        let mut cmd = std::process::Command::new("sh");
        if let Some(path) = self.path {
            cmd.env("PATH", path);
        }
        cmd.args(["-c", self.command])
            .current_dir(self.dest)
            .envs(self.env)
            .env("RING_ROOT_PATH", self.source)
            .env("RING_WORKTREE_PATH", self.dest);
        if let Some(name) = self.name {
            cmd.env("RING_WORKSPACE_NAME", name);
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own process group, so a timeout stops what it started too.
            .process_group(0)
            .spawn()
            .map_err(|e| e.to_string())?;
        // Read both pipes as it runs (a full pipe would stall the command),
        // keeping the last OUTPUT_TAIL bytes of each.
        let stdout = crate::agenttask::collect(child.stdout.take(), Some(OUTPUT_TAIL));
        let stderr = crate::agenttask::collect(child.stderr.take(), Some(OUTPUT_TAIL));
        let exited = crate::agenttask::wait_unreaped(&child, limit).inspect_err(|_| {
            crate::agenttask::kill_group(&child);
            let _ = child.wait();
        })?;
        let Some(ok) = exited else {
            crate::agenttask::kill_group(&child);
            let _ = child.wait();
            return Err(format!(
                "{what} did not finish within {} minutes and was stopped",
                limit.as_secs() / 60
            ));
        };
        // A successful setup may leave a service running on purpose; a
        // failed one's leftovers go (signalled before reaping, so the group
        // id is still this child's).
        if ok {
            let _ = child.wait();
            return Ok(());
        }
        crate::agenttask::kill_group(&child);
        let status = child.wait().map_err(|e| e.to_string())?;
        // Something it started in the background may keep a pipe open: take
        // what arrived instead of waiting for it.
        let text = |c: crate::agenttask::Collected| {
            let bytes = c.finish(crate::agenttask::OUTPUT_GRACE, Some(OUTPUT_TAIL));
            String::from_utf8_lossy(&bytes).into_owned()
        };
        Err(format!(
            "{what} failed ({status}):\n{}\n{}",
            text(stdout),
            text(stderr)
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn copied_files_keep_their_modes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ring-copy-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for (name, m) in [("secret", 0o600), ("tool", 0o755)] {
            let p = dir.join("src").join(name);
            std::fs::write(&p, name).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(m)).unwrap();
        }
        let mut created = false;
        super::copy_tree(&dir.join("src"), &dir.join("dest"), &mut created).unwrap();
        assert!(created);
        assert_eq!(mode(&dir.join("dest/secret")), 0o600);
        assert_eq!(mode(&dir.join("dest/tool")), 0o755);
        assert_eq!(
            std::fs::read_to_string(dir.join("dest/tool")).unwrap(),
            "tool"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trust_summary_names_every_variable_and_path() {
        let mut config = super::Config {
            copy_files: vec![".env".into()],
            setup: Some("npm ci".into()),
            ..Default::default()
        };
        config.env.insert("LD_PRELOAD".into(), "x.so".into());
        config.env.insert("APP".into(), "dev".into());
        assert_eq!(
            config.trust_summary(),
            "Environment: APP, LD_PRELOAD\nCopied: .env\nShared: none\nSetup: npm ci"
        );
        config.shared_dirs = (0..14).map(|i| format!("d{i}")).collect();
        assert!(config.trust_summary().contains("d11 and 2 more"));
        config.env = (0..20)
            .map(|i| (format!("V{i:02}"), String::new()))
            .collect();
        assert!(config.trust_summary().contains("V19"));
    }

    use super::*;

    #[test]
    fn teardown_is_the_projects_own_and_runs_in_the_worktree() {
        let base = std::env::temp_dir().join(format!("ring-teardown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (repo, tree) = (base.join("repo"), base.join("tree"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        assert_eq!(teardown_of(&repo), Ok(None));
        let file = |text: &str| std::fs::write(repo.join("ringmaster.toml"), text).unwrap();
        file("[workspace]\nteardown = ' '");
        assert_eq!(teardown_of(&repo), Ok(None));
        file("[workspace]\nteardown = 3");
        assert!(teardown_of(&repo).is_err());
        file(
            "[workspace]\nteardown = 'echo \"$STAGE $RING_ROOT_PATH $RING_WORKTREE_PATH\" > said; exit $CODE'\n[workspace.env]\nSTAGE = 'dev'\nCODE = '0'",
        );
        let mut t = teardown_of(&repo).unwrap().unwrap();
        t.run(&repo, &tree, None).unwrap();
        let said = std::fs::read_to_string(tree.join("said")).unwrap();
        assert_eq!(said, format!("dev {} {}\n", repo.display(), tree.display()));
        t.env.insert("CODE".into(), "4".into());
        let e = t.run(&repo, &tree, None).unwrap_err();
        assert!(e.starts_with("teardown failed"), "{e}");
        // Asked about together with the rest.
        let c = load(&repo).unwrap().unwrap();
        assert!(!c.is_empty() && c.trust_summary().contains("\nTeardown: echo"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn setup_stops_at_its_time_limit_with_what_it_started() {
        let dir = std::env::temp_dir().join(format!("ring-setup-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            setup: Some("sleep 30 & echo $! > child; wait".into()),
            ..Config::default()
        };
        let started = std::time::Instant::now();
        let err = run_setup_within(
            &dir,
            &dir,
            "t",
            &cfg,
            None,
            std::time::Duration::from_millis(500),
        )
        .unwrap_err();
        assert!(err.contains("did not finish"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let child: libc::pid_t = std::fs::read_to_string(dir.join("child"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // The background sleep was in the group and is gone (or a zombie
        // reaped by init shortly after).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while unsafe { libc::kill(child, 0) } == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_ne!(unsafe { libc::kill(child, 0) }, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failing_setup_with_a_background_child_answers_at_once() {
        let dir = std::env::temp_dir().join(format!("ring-setup-bg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            setup: Some("sleep 30 & echo broke; exit 2".into()),
            ..Config::default()
        };
        let started = std::time::Instant::now();
        let err = run_setup(&dir, &dir, "t", &cfg, None).unwrap_err();
        assert!(err.contains("broke"), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(8));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn setup_errors_keep_only_the_end_of_long_output() {
        let dir = std::env::temp_dir().join(format!("ring-setup-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            setup: Some("head -c 300000 /dev/zero | tr '\\0' a; printf END; exit 3".into()),
            ..Config::default()
        };
        let err = run_setup(&dir, &dir, "t", &cfg, None).unwrap_err();
        assert!(err.len() < OUTPUT_TAIL * 2 + 200, "{}", err.len());
        assert!(err.contains("END"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_shared_folders_are_skipped_and_failures_clean_up() {
        let base = std::env::temp_dir().join(format!("ring-setup-skip-{}", std::process::id()));
        let source = base.join("source");
        let dest = base.join("dest");
        std::fs::create_dir_all(source.join("data/locked")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(source.join("data/a.txt"), "a").unwrap();
        std::fs::write(source.join("data/locked/secret"), "s").unwrap();
        let cfg = Config {
            copy_files: vec!["data".into()],
            shared_dirs: vec!["node_modules".into()],
            ..Config::default()
        };
        use std::os::unix::fs::PermissionsExt;
        let lock = |mode| {
            std::fs::set_permissions(
                source.join("data/locked/secret"),
                std::fs::Permissions::from_mode(mode),
            )
            .unwrap()
        };
        // An unreadable file stops the copy part way: nothing stays behind.
        lock(0o000);
        // root reads anything (the Linux test image runs as root).
        if unsafe { libc::geteuid() } != 0 {
            let err = prepare(&source, &dest, &cfg).unwrap_err();
            assert!(err.starts_with("data:"), "{err}");
        }
        lock(0o644);
        assert!(!dest.join("data").exists());
        // Retrying now works, and the missing shared folder is reported.
        assert_eq!(prepare(&source, &dest, &cfg).unwrap(), vec!["node_modules"]);
        assert_eq!(
            std::fs::read_to_string(dest.join("data/locked/secret")).unwrap(),
            "s"
        );
        assert!(std::fs::symlink_metadata(dest.join("node_modules")).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn configuration_shared_paths_and_setup_env() {
        let base = std::env::temp_dir().join(format!("ring-setup-shared-{}", std::process::id()));
        let source = base.join("source");
        let dest = base.join("dest");
        std::fs::create_dir_all(source.join("cache")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(source.join("ringmaster.toml"), "[workspace]\nshared_dirs = ['cache']\nsetup = 'printf %s \"$PROJECT_VALUE $RING_WORKSPACE_NAME\" > result; printf %s \"$RING_ROOT_PATH\" > root; printf %s \"$RING_WORKTREE_PATH\" > here'\n[workspace.env]\nPROJECT_VALUE = 'ready'\nRING_WORKSPACE_NAME = 'overridden'\n").unwrap();
        let cfg = load(&source).unwrap().unwrap();
        prepare(&source, &dest, &cfg).unwrap();
        assert_eq!(
            dest.join("cache").canonicalize().unwrap(),
            source.join("cache").canonicalize().unwrap()
        );
        run_setup(&source, &dest, "fix login", &cfg, None).unwrap();
        let tools = base.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let with_path = Config {
            setup: Some("printf %s \"$PATH\" > path".into()),
            ..Config::default()
        };
        let path = format!("{}:/usr/bin:/bin", tools.display());
        run_setup(&source, &dest, "x", &with_path, Some(&path)).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("path")).unwrap(), path);
        let read = |f: &str| std::fs::read_to_string(dest.join(f)).unwrap();
        assert_eq!(read("result"), "ready fix login");
        assert_eq!(read("root"), source.to_string_lossy());
        assert_eq!(read("here"), dest.to_string_lossy());
        let evil = Config {
            copy_files: vec!["outside".into()],
            ..Config::default()
        };
        std::os::unix::fs::symlink(&dest, source.join("outside")).unwrap();
        assert!(prepare(&source, &dest, &evil).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn prepares_without_overwrite_or_escape() {
        let base = std::env::temp_dir().join(format!("ring-setup-{}", std::process::id()));
        let source = base.join("source");
        let dest = base.join("dest");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(source.join(".env"), "VALUE=yes").unwrap();
        let mut cfg = Config {
            copy_files: vec![".env".into()],
            ..Config::default()
        };
        prepare(&source, &dest, &cfg).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join(".env")).unwrap(),
            "VALUE=yes"
        );
        assert!(prepare(&source, &dest, &cfg).is_err());
        cfg.copy_files = vec!["../escape".into()];
        assert!(prepare(&source, &dest, &cfg).is_err());
        cfg.copy_files = vec![".env".into(), "missing".into()];
        std::fs::remove_file(dest.join(".env")).unwrap();
        assert!(prepare(&source, &dest, &cfg).is_err());
        assert!(
            !dest.join(".env").exists(),
            "validate every entry before writing"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
