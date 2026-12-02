//! Plugins (as in Herdr): a folder in `~/.config/ringmaster/plugins/` with a
//! `ring-plugin.toml` manifest and commands in any language. Ringmaster runs
//! them with context in the environment; they call back through the
//! `ring` CLI (`$RING_BIN_PATH`), which is the whole plugin API.
//!
//! ```toml
//! id = "me.tools"
//! name = "Tools"
//! version = "0.1.0"
//!
//! [[actions]]            # command palette, `plugin:me.tools.hello` keybind
//! id = "hello"
//! title = "Say hello"
//! command = ["sh", "hello.sh"]
//!
//! [[events]]             # the core runs these
//! on = "agent.blocked"   # terminal.created|terminal.exited|agent.<state>|agent.status
//! command = ["sh", "notify.sh"]
//!
//! [[startup]]            # once, when the core starts
//! command = ["sh", "restore.sh"]
//!
//! [[panes]]              # a terminal running the command, opened from the palette
//! id = "board"
//! title = "Project board"
//! placement = "split"    # or "tab"
//! command = ["./board"]
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

pub const MANIFEST: &str = "ring-plugin.toml";
/// The manifest's name from when the app was Silk (still read).
pub const LEGACY_MANIFEST: &str = "silk-plugin.toml";

/// A plugin folder's manifest file: the current name, else the old one.
pub fn manifest_in(root: &Path) -> PathBuf {
    let file = root.join(MANIFEST);
    if !file.exists() && root.join(LEGACY_MANIFEST).exists() {
        return root.join(LEGACY_MANIFEST);
    }
    file
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub actions: Vec<Entry>,
    #[serde(default)]
    pub events: Vec<Hook>,
    #[serde(default)]
    pub startup: Vec<Startup>,
    #[serde(default)]
    pub panes: Vec<PaneEntry>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub on: String,
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Startup {
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PaneEntry {
    pub id: String,
    pub title: String,
    #[serde(default = "split")]
    pub placement: String,
    pub command: Vec<String>,
}

fn split() -> String {
    "split".into()
}

#[derive(Clone, Debug)]
pub struct Plugin {
    pub root: PathBuf,
    pub manifest: Manifest,
}

pub fn dir() -> PathBuf {
    crate::config::config_dir().join("plugins")
}

fn valid_id(id: &str, dots: bool) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c) || (dots && c == '.'))
}

pub fn parse(text: &str) -> Result<Manifest, String> {
    let m: Manifest = toml::from_str(text).map_err(|e| e.to_string())?;
    if !valid_id(&m.id, true) {
        return Err(format!("plugin id {:?}: letters, digits, . - _ :", m.id));
    }
    let local = m
        .actions
        .iter()
        .map(|a| &a.id)
        .chain(m.panes.iter().map(|p| &p.id));
    for id in local {
        if !valid_id(id, false) {
            return Err(format!("id {id:?}: letters, digits, - _ : (no dots)"));
        }
    }
    let commands = m
        .actions
        .iter()
        .map(|a| &a.command)
        .chain(m.events.iter().map(|e| &e.command))
        .chain(m.startup.iter().map(|s| &s.command))
        .chain(m.panes.iter().map(|p| &p.command));
    for c in commands {
        if c.is_empty() {
            return Err("a command is empty (it's an argv list)".into());
        }
    }
    for p in &m.panes {
        if !matches!(p.placement.as_str(), "split" | "tab") {
            return Err(format!("pane {}: placement is \"split\" or \"tab\"", p.id));
        }
    }
    Ok(m)
}

/// Every plugin folder (symlinks count), sorted by id. Broken ones come
/// back as (folder, error). Files are read fresh each time.
pub fn discover() -> (Vec<Plugin>, Vec<(PathBuf, String)>) {
    let mut found = BTreeMap::new();
    let mut broken = Vec::new();
    for entry in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let root = entry.path();
        let file = manifest_in(&root);
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        match parse(&text) {
            Ok(m) if found.contains_key(&m.id) => {
                broken.push((root, format!("id {} is used twice", m.id)));
            }
            Ok(m) => {
                found.insert(m.id.clone(), Plugin { root, manifest: m });
            }
            Err(e) => broken.push((root, e)),
        }
    }
    (found.into_values().collect(), broken)
}

/// `id.action` → (plugin, action).
pub fn find_action(name: &str) -> Option<(Plugin, Entry)> {
    let (plugins, _) = discover();
    plugins.into_iter().find_map(|p| {
        let a = p
            .manifest
            .actions
            .iter()
            .find(|a| format!("{}.{}", p.manifest.id, a.id) == name)?
            .clone();
        Some((p, a))
    })
}

pub fn find_pane(name: &str) -> Option<(Plugin, PaneEntry)> {
    let (plugins, _) = discover();
    plugins.into_iter().find_map(|p| {
        let e = p
            .manifest
            .panes
            .iter()
            .find(|e| format!("{}.{}", p.manifest.id, e.id) == name)?
            .clone();
        Some((p, e))
    })
}

impl Plugin {
    pub fn config_dir(&self) -> PathBuf {
        crate::config::config_dir()
            .join("plugin-config")
            .join(&self.manifest.id)
    }

    pub fn state_dir(&self) -> PathBuf {
        crate::session::state_dir()
            .join("plugins")
            .join(&self.manifest.id)
    }

    /// What every plugin command gets, plus `extra`.
    pub fn env(&self, extra: &[(&str, String)]) -> Vec<(String, String)> {
        let _ = std::fs::create_dir_all(self.config_dir());
        let _ = std::fs::create_dir_all(self.state_dir());
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ring"));
        let mut env = vec![
            ("RING_BIN_PATH".into(), exe.to_string_lossy().into_owned()),
            (
                "RING_SOCKET".into(),
                super::socket_path().to_string_lossy().into_owned(),
            ),
            ("RING_PLUGIN_ID".into(), self.manifest.id.clone()),
            (
                "RING_PLUGIN_ROOT".into(),
                self.root.to_string_lossy().into_owned(),
            ),
            (
                "RING_PLUGIN_CONFIG_DIR".into(),
                self.config_dir().to_string_lossy().into_owned(),
            ),
            (
                "RING_PLUGIN_STATE_DIR".into(),
                self.state_dir().to_string_lossy().into_owned(),
            ),
        ];
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
        env
    }

    /// Runs `argv` in the plugin's folder without waiting; output goes to
    /// `log` in its state folder.
    pub fn spawn(&self, argv: &[String], env: &[(String, String)]) -> Result<(), String> {
        let mut cmd = self.command(argv, env)?;
        let log = self.state_dir().join("log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .map_err(|e| format!("{}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        cmd.stdin(Stdio::null()).stdout(out).stderr(err);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{}: {}: {e}", self.manifest.id, argv[0]))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    /// The command, ready to run (relative programs are in the plugin).
    pub fn command(&self, argv: &[String], env: &[(String, String)]) -> Result<Command, String> {
        let program = argv.first().ok_or("empty command")?;
        let program = if program.contains('/') {
            resolve(&self.root, program)
        } else {
            PathBuf::from(program)
        };
        let mut cmd = Command::new(program);
        cmd.args(&argv[1..])
            .current_dir(&self.root)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .env_remove("RING_TERMINAL_ID");
        Ok(cmd)
    }
}

fn resolve(root: &Path, program: &str) -> PathBuf {
    let p = Path::new(program);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Names an event hook can listen to for a core event, most specific
/// first: `terminal.created`, `terminal.exited`, `agent.status` and
/// `agent.<state>`.
pub fn event_names(ev: &serde_json::Value) -> Vec<String> {
    match ev["ev"].as_str() {
        Some("created") => vec!["terminal.created".into()],
        Some("exit") => vec!["terminal.exited".into()],
        Some("status") => {
            let mut names = vec!["agent.status".to_string()];
            if let Some(state) = ev["status"]["state"].as_str() {
                names.insert(0, format!("agent.{state}"));
            }
            names
        }
        _ => Vec::new(),
    }
}

/// Runs every hook that listens to this core event.
pub fn fire(ev: &serde_json::Value) {
    let names = event_names(ev);
    if names.is_empty() {
        return;
    }
    let (plugins, _) = discover();
    for p in plugins {
        for hook in p.manifest.events.iter().filter(|h| names.contains(&h.on)) {
            let mut extra = vec![
                ("RING_PLUGIN_EVENT", hook.on.clone()),
                ("RING_PLUGIN_EVENT_JSON", ev.to_string()),
            ];
            if let Some(t) = ev["t"].as_str() {
                extra.push(("RING_PLUGIN_TERMINAL", t.to_string()));
            }
            if let Err(e) = p.spawn(&hook.command, &p.env(&extra)) {
                eprintln!("ring: plugin {}: {e}", p.manifest.id);
            }
        }
    }
}

/// Startup hooks of every plugin (the core calls this once it listens).
pub fn startup() {
    let (plugins, broken) = discover();
    for (root, e) in broken {
        eprintln!("ring: plugin {}: {e}", root.display());
    }
    for p in plugins {
        for s in &p.manifest.startup {
            let env = p.env(&[("RING_PLUGIN_EVENT", "startup".into())]);
            if let Err(e) = p.spawn(&s.command, &env) {
                eprintln!("ring: plugin {}: {e}", p.manifest.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_old_manifest_name() {
        let root = std::env::temp_dir().join(format!("ring-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(
            manifest_in(&root),
            root.join(MANIFEST),
            "neither: the new name"
        );
        std::fs::write(root.join(LEGACY_MANIFEST), "").unwrap();
        assert_eq!(manifest_in(&root), root.join(LEGACY_MANIFEST));
        std::fs::write(root.join(MANIFEST), "").unwrap();
        assert_eq!(manifest_in(&root), root.join(MANIFEST), "the new one wins");
        let _ = std::fs::remove_dir_all(root);
    }
    use serde_json::json;

    #[test]
    fn parses_and_checks_manifests() {
        let m = parse(
            r#"
id = "me.tools"
name = "Tools"
version = "0.1.0"
[[actions]]
id = "hello"
title = "Say hello"
command = ["sh", "hello.sh"]
[[events]]
on = "agent.blocked"
command = ["sh", "n.sh"]
[[panes]]
id = "board"
title = "Board"
command = ["./board"]
"#,
        )
        .unwrap();
        assert_eq!(m.actions[0].command, ["sh", "hello.sh"]);
        assert_eq!(m.panes[0].placement, "split");
        let base = "id = \"x\"\nname = \"x\"\nversion = \"1\"\n";
        assert!(
            parse(&format!(
                "{base}[[actions]]\nid = \"a.b\"\ntitle = \"t\"\ncommand = [\"x\"]"
            ))
            .is_err()
        );
        assert!(
            parse(&format!(
                "{base}[[actions]]\nid = \"a\"\ntitle = \"t\"\ncommand = []"
            ))
            .is_err()
        );
        assert!(parse(&format!("{base}[[panes]]\nid = \"a\"\ntitle = \"t\"\nplacement = \"float\"\ncommand = [\"x\"]")).is_err());
        assert!(parse("id = \"x y\"\nname = \"x\"\nversion = \"1\"").is_err());
        assert!(parse(&format!("{base}typo = 1")).is_err());
    }

    #[test]
    fn event_names_for_core_events() {
        assert_eq!(
            event_names(&json!({"ev": "created", "t": "t1"})),
            ["terminal.created"]
        );
        assert_eq!(
            event_names(&json!({"ev": "status", "status": {"state": "blocked"}})),
            ["agent.blocked", "agent.status"]
        );
        assert_eq!(
            event_names(&json!({"ev": "status", "status": null})),
            ["agent.status"]
        );
        assert!(event_names(&json!({"ev": "data"})).is_empty());
    }
}
