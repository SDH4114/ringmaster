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
//!
//! `plugins-off.toml` beside the folder names the ones that are off
//! (`ring extensions plugins`).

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
    /// One that is off adds nothing and runs nothing.
    pub on: bool,
}

pub fn dir() -> PathBuf {
    crate::config::config_dir().join("plugins")
}

pub fn valid_id(id: &str, dots: bool) -> bool {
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

/// Which plugins are off, by the name of their folder in `plugins/` (an id
/// can change in the manifest, a folder's name can't without the person).
const OFF: &str = "plugins-off.toml";

#[derive(Default, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Off {
    #[serde(default)]
    off: std::collections::BTreeSet<String>,
}

/// The file that says which plugins are off, for the plugins in `dir`.
pub fn off_file(dir: &Path) -> PathBuf {
    dir.with_file_name(OFF)
}

fn read_off(dir: &Path) -> Result<Off, String> {
    let file = off_file(dir);
    match std::fs::read_to_string(&file) {
        Ok(text) => {
            toml::from_str(&text).map_err(|e| format!("{}: {}", file.display(), e.message()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Off::default()),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Turns the plugin in the folder `name` of `dir` on or off.
pub fn turn(dir: &Path, name: &str, on: bool) -> Result<(), String> {
    let mut all = read_off(dir)?;
    let changed = match on {
        true => all.off.remove(name),
        false => all.off.insert(name.to_string()),
    };
    if !changed {
        return Ok(());
    }
    let file = off_file(dir);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let text = toml::to_string(&all).map_err(|e| e.to_string())?;
    let head = "# Plugins that are off (`ring extensions plugins`).\n";
    crate::config::replace(&file, &format!("{head}{text}"))
}

/// Every plugin in `dir` (symlinks count), sorted by id, also those that
/// are off. Broken ones come back as (folder, error). Files are read fresh
/// each time. When the list of the ones that are off can't be read, all are
/// off: one of them may be a plugin nobody agreed to yet.
pub fn all_in(dir: &Path) -> (Vec<Plugin>, Vec<(PathBuf, String)>) {
    let mut found = BTreeMap::new();
    let mut broken = Vec::new();
    let off = read_off(dir);
    if let Err(e) = &off {
        broken.push((off_file(dir), format!("all plugins are off: {e}")));
    }
    let mut roots: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    roots.sort();
    for root in roots {
        let file = manifest_in(&root);
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        let on = off.as_ref().is_ok_and(|o| !o.off.contains(&*name));
        match parse(&text) {
            Ok(m) if found.contains_key(&m.id) => {
                broken.push((root, format!("id {} is used twice", m.id)));
            }
            Ok(m) => {
                let id = m.id.clone();
                let plugin = Plugin {
                    root,
                    manifest: m,
                    on,
                };
                found.insert(id, plugin);
            }
            Err(e) => broken.push((root, e)),
        }
    }
    (found.into_values().collect(), broken)
}

/// Every plugin, also those that are off.
pub fn all() -> (Vec<Plugin>, Vec<(PathBuf, String)>) {
    all_in(&dir())
}

/// The plugins that are on.
pub fn discover() -> (Vec<Plugin>, Vec<(PathBuf, String)>) {
    let (mut found, broken) = all();
    found.retain(|p| p.on);
    (found, broken)
}

/// `id.action` → (plugin, action).
pub fn find_action(name: &str) -> Option<(Plugin, Entry)> {
    action_in(discover().0, name)
}

pub fn action_in(plugins: Vec<Plugin>, name: &str) -> Option<(Plugin, Entry)> {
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

/// Event names a hook's `on` can take.
pub const EVENTS: [&str; 8] = [
    "terminal.created",
    "terminal.exited",
    "agent.status",
    "agent.idle",
    "agent.working",
    "agent.done",
    "agent.blocked",
    "agent.error",
];

/// Problems with the plugin in `root` that `parse` can't see: programs
/// that are missing or not executable, scripts without a shebang, hooks on
/// events that never come. Empty = ready. `on_path`: whether a bare
/// program name (`sh`, `python3`) can be found.
pub fn check(root: &Path, on_path: &dyn Fn(&str) -> bool) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let file = manifest_in(root);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => return vec![format!("{}: {e}", file.display())],
    };
    let m = match parse(&text) {
        Ok(m) => m,
        Err(e) => return vec![format!("{}: {e}", MANIFEST)],
    };
    let mut out = Vec::new();
    if m.actions.is_empty() && m.panes.is_empty() && m.events.is_empty() && m.startup.is_empty() {
        out.push("the plugin has no actions, panes, events or startup commands".into());
    }
    let mut commands: Vec<(String, &Vec<String>)> = Vec::new();
    commands.extend(
        m.actions
            .iter()
            .map(|a| (format!("action {}", a.id), &a.command)),
    );
    commands.extend(
        m.panes
            .iter()
            .map(|p| (format!("pane {}", p.id), &p.command)),
    );
    commands.extend(
        m.events
            .iter()
            .map(|e| (format!("event {}", e.on), &e.command)),
    );
    commands.extend(
        m.startup
            .iter()
            .map(|s| ("startup".to_string(), &s.command)),
    );
    for e in &m.events {
        if !EVENTS.contains(&e.on.as_str()) {
            out.push(format!(
                "event {:?} never comes (one of: {})",
                e.on,
                EVENTS.join(", ")
            ));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (what, argv) in commands {
        let program = &argv[0];
        // An interpreter's script (`sh hello.sh`) must exist too.
        let script = argv
            .get(1)
            .filter(|a| !a.starts_with('-') && root.join(a).is_file())
            .map(|a| root.join(a));
        if program.contains('/') {
            let path = resolve(root, program);
            match std::fs::metadata(&path) {
                Err(_) => out.push(format!("{what}: {} doesn't exist", path.display())),
                Ok(meta) if meta.permissions().mode() & 0o111 == 0 => out.push(format!(
                    "{what}: {} is not executable (chmod +x)",
                    path.display()
                )),
                Ok(_) => {
                    if seen.insert(path.clone()) && !starts_with_shebang_or_binary(&path) {
                        out.push(format!(
                            "{what}: {} has no #! line (e.g. #!/bin/sh)",
                            path.display()
                        ));
                    }
                }
            }
        } else if !on_path(program) {
            out.push(format!("{what}: program {program:?} is not on PATH"));
        }
        if script.is_none()
            && let Some(arg) = argv.get(1)
            && is_interpreter(program)
            && !arg.starts_with('-')
            && looks_like_file(arg)
        {
            out.push(format!("{what}: {arg} doesn't exist in the plugin folder"));
        }
    }
    out
}

fn is_interpreter(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "python"
            | "python3"
            | "node"
            | "ruby"
            | "perl"
            | "deno"
            | "bun"
    )
}

fn looks_like_file(arg: &str) -> bool {
    !arg.contains(char::is_whitespace)
        && [
            ".sh", ".py", ".js", ".mjs", ".ts", ".rb", ".pl", ".zsh", ".bash", ".fish",
        ]
        .iter()
        .any(|ext| arg.ends_with(ext))
}

/// A script starts with `#!`; a compiled program (Mach-O) is fine too.
fn starts_with_shebang_or_binary(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 4];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    let head = &head[..n];
    head.starts_with(b"#!")
        || [
            [0xcf, 0xfa, 0xed, 0xfe],
            [0xca, 0xfe, 0xba, 0xbe],
            [0xfe, 0xed, 0xfa, 0xcf],
        ]
        .iter()
        .any(|magic| head == magic)
}

/// A bare program name found in PATH.
pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
}

/// Makes a working plugin `id` in `folder` (created; must not exist): a
/// manifest with one action and one event hook, and their scripts.
pub fn scaffold(folder: &Path, id: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if !valid_id(id, true) {
        return Err(format!("plugin id {id:?}: letters, digits, . - _ :"));
    }
    if folder.exists() {
        return Err(format!("{} exists already", folder.display()));
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let name = id.rsplit('.').next().unwrap_or(id);
    let manifest = format!(
        r#"id = "{id}"
name = "{name}"
version = "0.1.0"
description = "What this plugin does"

# Command palette (Cmd+Shift+P); keybind: plugin:{id}.hello
[[actions]]
id = "hello"
title = "{name}: say hello"
command = ["./hello.sh"]

# Runs in the core when an agent finishes. Events: {events}
[[events]]
on = "agent.done"
command = ["./on-done.sh"]
"#,
        events = EVENTS.join(", ")
    );
    let hello = r#"#!/bin/sh
# An action: runs with RING_PLUGIN_TERMINAL (the focused terminal) and
# RING_PLUGIN_CWD (its folder). Talk to Ringmaster through "$RING_BIN_PATH".
set -u
echo "hello from $RING_PLUGIN_ID in ${RING_PLUGIN_CWD:-?}"
# Show it on the terminal the action ran from (a badge and a toast).
if [ -n "${RING_PLUGIN_TERMINAL:-}" ]; then
  "$RING_BIN_PATH" status done --t "$RING_PLUGIN_TERMINAL" --app "$RING_PLUGIN_ID" \
    --msg "hello from $RING_PLUGIN_ID" || echo "no Ringmaster core to tell"
fi
"#;
    let on_done = r#"#!/bin/sh
# An event hook: RING_PLUGIN_EVENT, RING_PLUGIN_EVENT_JSON and
# RING_PLUGIN_TERMINAL tell what happened. Keep hooks quick; output goes to
# the plugin's log (ring plugin log <id>).
set -eu
echo "$(date '+%H:%M:%S') $RING_PLUGIN_EVENT ${RING_PLUGIN_TERMINAL:-}"
"#;
    let write = |file: &str, text: &str, exec: bool| -> Result<(), String> {
        let path = folder.join(file);
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        if exec {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    };
    write(MANIFEST, &manifest, false)?;
    write("hello.sh", hello, true)?;
    write("on-done.sh", on_done, true)?;
    Ok(())
}

/// The folder of plugin `id_or_folder`: an installed plugin's id, else a
/// path to a folder with a manifest.
pub fn locate(id_or_folder: &str) -> Option<PathBuf> {
    let (found, broken) = all();
    if let Some(p) = found.into_iter().find(|p| p.manifest.id == id_or_folder) {
        return Some(p.root);
    }
    let installed = dir().join(id_or_folder);
    if broken.iter().any(|(r, _)| *r == installed) {
        return Some(installed);
    }
    let folder = PathBuf::from(id_or_folder);
    manifest_in(&folder).exists().then_some(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_plugin_passes_its_check_and_problems_are_named() {
        let base = std::env::temp_dir().join(format!("ring-plugin-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("me.demo");
        scaffold(&root, "me.demo").unwrap();
        assert!(scaffold(&root, "me.demo").is_err(), "never overwrites");
        let everything = |_: &str| true;
        assert_eq!(check(&root, &everything), Vec::<String>::new());
        let m = parse(&std::fs::read_to_string(root.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(m.actions[0].id, "hello");

        // A typo'd event, a missing script, a script that can't run and an
        // interpreter that isn't installed.
        std::fs::write(
            root.join(MANIFEST),
            r#"id = "me.demo"
name = "d"
version = "0.1.0"
[[actions]]
id = "a"
title = "A"
command = ["sh", "gone.sh"]
[[actions]]
id = "b"
title = "B"
command = ["./on-done.sh"]
[[actions]]
id = "c"
title = "C"
command = ["nosuchtool", "x"]
[[events]]
on = "agent.finished"
command = ["./hello.sh"]
"#,
        )
        .unwrap();
        std::fs::write(root.join("on-done.sh"), "echo no shebang\n").unwrap();
        let problems = check(&root, &|p| p != "nosuchtool");
        let all = problems.join("\n");
        assert!(all.contains("\"agent.finished\" never comes"), "{all}");
        assert!(all.contains("gone.sh doesn't exist"), "{all}");
        assert!(all.contains("has no #! line"), "{all}");
        assert!(all.contains("\"nosuchtool\" is not on PATH"), "{all}");
        assert_eq!(problems.len(), 4, "{all}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_plugin_that_is_off_stays_off() {
        let base = std::env::temp_dir().join(format!("ring-plugin-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("plugins");
        let on = || -> Vec<(String, bool)> {
            let (all, _) = all_in(&dir);
            all.into_iter().map(|p| (p.manifest.id, p.on)).collect()
        };
        let is = |id: &str, on: bool| (id.to_string(), on);
        scaffold(&dir.join("a"), "a").unwrap();
        scaffold(&dir.join("b"), "b").unwrap();
        // Plugins from before there was a switch are on.
        assert_eq!(on(), [is("a", true), is("b", true)]);
        turn(&dir, "a", false).unwrap();
        // Before the folder is there, too.
        turn(&dir, "c", false).unwrap();
        scaffold(&dir.join("c"), "c").unwrap();
        assert_eq!(on(), [is("a", false), is("b", true), is("c", false)]);
        // Another id in the manifest doesn't turn it on.
        let file = dir.join("a").join(MANIFEST);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("id = \"a\"", "id = \"z\"")).unwrap();
        assert_eq!(on(), [is("b", true), is("c", false), is("z", false)]);
        turn(&dir, "a", true).unwrap();
        assert_eq!(on()[2], is("z", true));
        // A file nobody can read turns nothing on and stays as it is.
        std::fs::write(off_file(&dir), "off = [").unwrap();
        assert!(on().iter().all(|p| !p.1));
        assert!(all_in(&dir).1[0].1.starts_with("all plugins are off"));
        assert!(turn(&dir, "b", true).is_err());
        assert_eq!(std::fs::read_to_string(off_file(&dir)).unwrap(), "off = [");
        let _ = std::fs::remove_dir_all(base);
    }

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
