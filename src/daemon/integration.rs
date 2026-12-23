//! Agent integrations: make agents report their status to Ringmaster without
//! them knowing about OSC 7501. `ring integration install claude` adds
//! Claude Code hooks that run `ring status <state>` for the terminal the
//! agent runs in ($RING_TERMINAL_ID). Outside Ringmaster the hook does nothing.
//!
//! Claude Code events → status:
//!   SessionStart → idle, UserPromptSubmit / PreToolUse / PostToolUse →
//!   working, PermissionRequest (a permission dialog shows) and
//!   Notification (a permission or question prompt) → blocked,
//!   Stop → done, SessionEnd → clear.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Every hook entry Ringmaster writes runs this script (so uninstall finds them).
pub const SCRIPT: &str = "ring-agent-state.sh";

const SCRIPT_BODY: &str = r#"#!/bin/sh
# Installed by `ring integration install claude`. Reports Claude Code's
# state to the Ringmaster terminal it runs in; does nothing outside Ringmaster.
[ -n "$RING_TERMINAL_ID" ] && [ -x "$RING_BIN_PATH" ] || exit 0
state="$1"
if [ "$state" = notification ]; then
  # Only prompts that wait for a person; "waiting for your input" is idle.
  input=$(cat)
  case "$input" in
    *permission*|*Permission*|*approve*|*question*|*elicitation*) state=blocked ;;
    *) exit 0 ;;
  esac
elif [ "$state" = blocked ] || [ "$state" = idle ]; then
  input=$(cat)
fi
if [ "$state" = blocked ] || [ "$state" = idle ]; then
  # What is asked (a permission and for what), for the Allow button, and
  # which session this is; an older ring without --hook-input gets the
  # plain report below.
  printf '%s' "$input" | "$RING_BIN_PATH" status "$state" --app claude --hook-input >/dev/null 2>&1 && exit 0
fi
"$RING_BIN_PATH" status "$state" --app claude >/dev/null 2>&1
exit 0
"#;

/// (Claude Code event, matcher, argument for the script).
const HOOKS: &[(&str, Option<&str>, &str)] = &[
    ("SessionStart", None, "idle"),
    ("UserPromptSubmit", None, "working"),
    ("PreToolUse", Some("*"), "working"),
    ("PostToolUse", Some("*"), "working"),
    // Right when Claude Code shows a permission dialog (Notification
    // may come later or not at all).
    ("PermissionRequest", Some("*"), "blocked"),
    ("Notification", None, "notification"),
    ("Stop", None, "done"),
    ("SessionEnd", None, "clear"),
];

pub const KNOWN: &[&str] = &["claude", "codex", "antigravity"];

/// Codex (0.17x) reads Claude Code-style hooks from `~/.codex/hooks.json`
/// with almost the same input; it has no Notification/SessionEnd. Codex
/// asks the user to trust new hooks before it runs them.
/// The installed Codex 0.178.0 also reports OSC 7501 natively (including
/// `state=idle:app=codex` at startup), independently of these hooks.
const CODEX_HOOKS: &[(&str, Option<&str>, &str)] = &[
    ("SessionStart", None, "idle"),
    ("UserPromptSubmit", None, "working"),
    ("PreToolUse", Some("*"), "working"),
    ("PostToolUse", Some("*"), "working"),
    ("PermissionRequest", Some("*"), "blocked"),
    ("Stop", None, "done"),
];

/// Codex's folder (`$CODEX_HOME`, else `~/.codex`).
pub fn codex_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".codex"))
}

/// The state script for `app` (the Claude one with its name).
fn script_body(app: &str) -> String {
    if app == "claude" {
        return SCRIPT_BODY.to_string();
    }
    SCRIPT_BODY
        .replace("install claude", &format!("install {app}"))
        .replace("Claude Code's", &format!("{app}'s"))
        .replace("--app claude", &format!("--app {app}"))
}

fn install_codex(dir: &Path) -> Result<String, String> {
    if !dir.is_dir() {
        return Err(format!(
            "{} doesn't exist: run Codex once first",
            dir.display()
        ));
    }
    let script = dir.join("hooks").join(SCRIPT);
    std::fs::create_dir_all(script.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;
    std::fs::write(&script, script_body("codex"))
        .map_err(|e| format!("{}: {e}", script.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    let path = dir.join("hooks.json");
    let new = with_hooks(read_settings(&path)?, &script, CODEX_HOOKS)?;
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    write_atomic(&path, &text)?;
    Ok(format!(
        "added Codex hooks to {}: Codex asks you to trust them once (new sessions)",
        path.display()
    ))
}

fn uninstall_codex(dir: &Path) -> Result<String, String> {
    let path = dir.join("hooks.json");
    if path.exists() {
        let new = without_ours(read_settings(&path)?);
        let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
        write_atomic(&path, &text)?;
    }
    let _ = std::fs::remove_file(dir.join("hooks").join(SCRIPT));
    Ok(format!(
        "removed Ringmaster's hooks from {}",
        path.display()
    ))
}

fn has_our_hooks(path: &Path) -> bool {
    read_settings(path).is_ok_and(|s| {
        s["hooks"].as_object().is_some_and(|h| {
            h.values()
                .flat_map(|l| l.as_array().into_iter().flatten())
                .any(is_ours)
        })
    })
}

/// Antigravity CLI (`agy`): hooks in `~/.gemini/config/hooks.json` (one
/// entry named "ringmaster") run this script, which reports the state and
/// prints `{}` (no decision). No PreToolUse hook: its output is a
/// permission decision, and Ringmaster must never decide those. A
/// permission dialog has no hook; Ringmaster sees it on the screen.
pub const AGY_SCRIPT: &str = "ring-agent-state.sh";
const AGY_ENTRY: &str = "ringmaster";
const AGY_SCRIPT_BODY: &str = r#"#!/bin/sh
# Installed by `ring integration install antigravity`. Reports Antigravity's
# state to the Ringmaster terminal it runs in; does nothing outside Ringmaster.
cat >/dev/null
printf '{}\n'
[ -n "$RING_TERMINAL_ID" ] && [ -x "$RING_BIN_PATH" ] || exit 0
"$RING_BIN_PATH" status "$1" --app agy >/dev/null 2>&1
exit 0
"#;

/// Antigravity's global config folder (`~/.gemini/config`).
pub fn antigravity_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".gemini")
        .join("config")
}

/// `hooks` (hooks.json) with Ringmaster's entry running `script`.
fn with_agy_hooks(mut hooks: Value, script: &Path) -> Result<Value, String> {
    let quoted = format!("'{}'", script.to_string_lossy().replace('\'', "'\\''"));
    let run = |state: &str| json!({"type": "command", "command": format!("{quoted} {state}"), "timeout": 5});
    let entry = json!({
        "SessionStart": [run("idle")],
        "PreInvocation": [run("working")],
        "PostToolUse": [{"matcher": "*", "hooks": [run("working")]}],
        "Stop": [run("done")],
    });
    hooks
        .as_object_mut()
        .ok_or("hooks.json is not a JSON object")?
        .insert(AGY_ENTRY.into(), entry);
    Ok(hooks)
}

fn install_antigravity(dir: &Path) -> Result<String, String> {
    if !dir.is_dir() {
        return Err(format!(
            "{} doesn't exist: run Antigravity (agy) once first",
            dir.display()
        ));
    }
    let script = dir.join("ringmaster").join(AGY_SCRIPT);
    std::fs::create_dir_all(script.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;
    std::fs::write(&script, AGY_SCRIPT_BODY).map_err(|e| format!("{}: {e}", script.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    let path = dir.join("hooks.json");
    let new = with_agy_hooks(read_settings(&path)?, &script)?;
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    write_atomic(&path, &text)?;
    Ok(format!(
        "added Antigravity hooks to {} (agy reports idle/working/done; restart agy)",
        path.display()
    ))
}

fn uninstall_antigravity(dir: &Path) -> Result<String, String> {
    let path = dir.join("hooks.json");
    let mut hooks = read_settings(&path)?;
    let had = hooks
        .as_object_mut()
        .is_some_and(|h| h.remove(AGY_ENTRY).is_some());
    if had {
        let text = serde_json::to_string_pretty(&hooks).map_err(|e| e.to_string())? + "\n";
        write_atomic(&path, &text)?;
    }
    let script = dir.join("ringmaster").join(AGY_SCRIPT);
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_dir(dir.join("ringmaster"));
    Ok(if had {
        format!("removed Antigravity hooks from {}", path.display())
    } else {
        "Antigravity hooks weren't installed".into()
    })
}

fn antigravity_installed(dir: &Path) -> bool {
    read_settings(&dir.join("hooks.json")).is_ok_and(|h| h.get(AGY_ENTRY).is_some())
}

/// An agent name as `ring integration` takes it.
fn agent_id(agent: &str) -> Option<&'static str> {
    match agent {
        "claude" => Some("claude"),
        "codex" => Some("codex"),
        "antigravity" | "agy" => Some("antigravity"),
        _ => None,
    }
}

/// The session a hook's input names (it goes into a command line: only
/// plain ids).
pub fn hook_session(input: &str) -> String {
    let v = serde_json::from_str::<Value>(input).unwrap_or_default();
    let id = v["session_id"].as_str().unwrap_or("");
    let plain = id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if plain { id.to_string() } else { String::new() }
}

/// What a Claude Code hook's input (JSON on stdin) asks of the person:
/// `kind` "permission" for a permission dialog (PermissionRequest, or a
/// permission_prompt Notification), and a short message ("Bash: npm
/// test"). Unknown input gives (None, "").
pub fn hook_ask(input: &str) -> (Option<String>, String) {
    let Ok(v) = serde_json::from_str::<Value>(input) else {
        return (None, String::new());
    };
    let event = v["hook_event_name"].as_str().unwrap_or("");
    let (kind, msg) = match event {
        "PermissionRequest" => {
            let tool = v["tool_name"].as_str().unwrap_or("a tool");
            let i = &v["tool_input"];
            let what = [
                "command",
                "file_path",
                "notebook_path",
                "url",
                "pattern",
                "query",
            ]
            .iter()
            .find_map(|k| i[*k].as_str())
            .unwrap_or("");
            let msg = if what.is_empty() {
                tool.to_string()
            } else {
                format!("{tool}: {what}")
            };
            (Some("permission"), msg)
        }
        "Notification" => {
            let kind = (v["notification_type"].as_str() == Some("permission_prompt"))
                .then_some("permission");
            (kind, v["message"].as_str().unwrap_or("").to_string())
        }
        _ => (None, String::new()),
    };
    // One line, short: it goes into a notification. Line breaks become
    // " ; " so a command that ran several lines still reads as chained
    // (`agents::is_safe_command` refuses it) and isn't one longer command.
    let msg = msg.replace("\r\n", "\n").replace(['\n', '\r'], " ; ");
    let msg: String = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    let msg = match msg.char_indices().nth(140) {
        Some((at, _)) => format!("{}…", &msg[..at]),
        None => msg,
    };
    (kind.map(String::from), msg)
}

/// Claude Code's status line runs this script: it hands the status line
/// input to `ring statusline` (plan limits for the usage bar), which prints
/// the user's own status line command, kept in `STATUSLINE_ORIGINAL`.
pub const STATUSLINE_SCRIPT: &str = "ring-statusline.sh";
pub const STATUSLINE_ORIGINAL: &str = "ring-statusline-original";

/// What the app installed while it was called Silk: still recognized as
/// its own, and replaced on launch (`migrate_from_silk`).
const LEGACY_SCRIPT: &str = "silk-agent-state.sh";
const LEGACY_STATUSLINE: &str = "silk-statusline.sh";
const LEGACY_ORIGINAL: &str = "silk-statusline-original";
const LEGACY_BACKUP: &str = "settings.json.before-silk";
const LEGACY_SKILLS: &[&str] = &["silk-theme", "silk-plugin", "silk-commands"];

// The installed binary is a plain assignment: inside "${X:-'...'}" sh
// keeps the single quotes, so the old script only worked where
// $RING_BIN_PATH was set (core terminals) and quietly saved nothing
// elsewhere.
fn statusline_body(ring: &Path) -> String {
    let quoted = format!("'{}'", ring.to_string_lossy().replace('\'', "'\\''"));
    format!(
        "#!/bin/sh\n# Installed by `ring integration install claude`: saves Claude Code's plan\n# limits for Ringmaster's usage bar, then prints your status line.\nRING=\"$RING_BIN_PATH\"\n[ -x \"$RING\" ] || RING={quoted}\n[ -x \"$RING\" ] || exit 0\nexec \"$RING\" statusline\n"
    )
}

/// The status line command Ringmaster replaced, if any.
pub fn statusline_original() -> Option<String> {
    std::fs::read_to_string(claude_dir().join("hooks").join(STATUSLINE_ORIGINAL))
        .ok()
        .filter(|c| !c.trim().is_empty())
}

fn statusline_is_ours(settings: &Value) -> bool {
    settings["statusLine"]["command"]
        .as_str()
        .is_some_and(|c| c.contains(STATUSLINE_SCRIPT) || c.contains(LEGACY_STATUSLINE))
}

/// `settings` with Ringmaster's status line, and the user's command it replaces
/// (None when there was none or it already was Ringmaster's).
pub fn with_statusline(
    mut settings: Value,
    script: &Path,
) -> Result<(Value, Option<String>), String> {
    let original = if statusline_is_ours(&settings) {
        None
    } else {
        settings["statusLine"]["command"]
            .as_str()
            .map(str::to_string)
    };
    let obj = settings
        .as_object_mut()
        .ok_or("settings.json is not a JSON object")?;
    let quoted = format!("'{}'", script.to_string_lossy().replace('\'', "'\\''"));
    let line = obj.entry("statusLine").or_insert_with(|| json!({}));
    if !line.is_object() {
        *line = json!({});
    }
    line["type"] = json!("command");
    line["command"] = json!(quoted);
    Ok((settings, original))
}

/// `settings` with Ringmaster's status line taken out: the user's `original`
/// command back, or no status line.
pub fn without_statusline(mut settings: Value, original: Option<&str>) -> Value {
    if !statusline_is_ours(&settings) {
        return settings;
    }
    match original {
        Some(cmd) => settings["statusLine"]["command"] = json!(cmd),
        None => {
            if let Some(obj) = settings.as_object_mut() {
                obj.remove("statusLine");
            }
        }
    }
    settings
}

/// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude"))
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hs| {
        hs.iter().any(|h| {
            h["command"]
                .as_str()
                .is_some_and(|c| c.contains(SCRIPT) || c.contains(LEGACY_SCRIPT))
        })
    })
}

/// `settings` with Ringmaster's hook entries removed (others untouched).
pub fn without_ours(mut settings: Value) -> Value {
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) {
        for list in hooks.values_mut() {
            if let Some(arr) = list.as_array_mut() {
                arr.retain(|e| !is_ours(e));
            }
        }
        hooks.retain(|_, list| list.as_array().is_none_or(|a| !a.is_empty()));
    }
    if settings["hooks"].as_object().is_some_and(|h| h.is_empty())
        && let Some(obj) = settings.as_object_mut()
    {
        obj.remove("hooks");
    }
    settings
}

/// `settings` with Ringmaster's hook entries (replacing older ones of ours).
pub fn with_ours(settings: Value, script: &Path) -> Result<Value, String> {
    with_hooks(settings, script, HOOKS)
}

/// `settings` with hook entries running `script` for `list`.
fn with_hooks(
    settings: Value,
    script: &Path,
    list: &[(&str, Option<&str>, &str)],
) -> Result<Value, String> {
    let mut settings = without_ours(settings);
    let obj = settings
        .as_object_mut()
        .ok_or("settings.json is not a JSON object")?;
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("\"hooks\" in settings.json is not an object")?;
    let quoted = format!("'{}'", script.to_string_lossy().replace('\'', "'\\''"));
    for (event, matcher, arg) in list {
        let mut entry = json!({"hooks": [{"type": "command", "command": format!("{quoted} {arg}"), "timeout": 5}]});
        if let Some(m) = matcher {
            entry["matcher"] = json!(m);
        }
        let list = hooks.entry(event.to_string()).or_insert_with(|| json!([]));
        list.as_array_mut()
            .ok_or(format!("hooks.{event} in settings.json is not a list"))?
            .push(entry);
    }
    Ok(settings)
}

fn read_settings(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes through a temporary file, so a crash never leaves half a file.
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("json.ringmaster-tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Makes `link` a symlink to `target` (replacing an older symlink, never a
/// real file). Returns what it did.
pub fn link_cli(link: &Path, target: &Path) -> Result<String, String> {
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    match std::fs::symlink_metadata(link) {
        Ok(m) if m.file_type().is_symlink() => {
            if std::fs::read_link(link).ok().as_deref() == Some(target) {
                return Ok(format!("{} already points here", link.display()));
            }
            std::fs::remove_file(link).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        Ok(_) => {
            return Err(format!(
                "{} exists and is not a link; remove it first",
                link.display()
            ));
        }
        Err(_) => {}
    }
    std::os::unix::fs::symlink(target, link).map_err(|e| format!("{}: {e}", link.display()))?;
    Ok(format!("{} -> {}", link.display(), target.display()))
}

/// Skills that teach an agent to make Ringmaster themes, plugins and commands
/// (`skills/` in the repo), installed as `<dir>/skills/<name>/SKILL.md`.
pub const SKILLS: &[(&str, &str)] = &[
    (
        "ringmaster-theme",
        include_str!("../../skills/ringmaster-theme/SKILL.md"),
    ),
    (
        "ringmaster-plugin",
        include_str!("../../skills/ringmaster-plugin/SKILL.md"),
    ),
    (
        "ringmaster-commands",
        include_str!("../../skills/ringmaster-commands/SKILL.md"),
    ),
    (
        "ringmaster-orchestrate",
        include_str!("../../skills/ringmaster-orchestrate/SKILL.md"),
    ),
];

/// Writes Ringmaster's skills under `dir/skills`; returns their folders.
pub fn write_skills(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (name, text) in SKILLS {
        let folder = dir.join("skills").join(name);
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let file = folder.join("SKILL.md");
        std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
        out.push(folder);
    }
    Ok(out)
}

/// Removes Ringmaster's skills from `dir/skills` (only their SKILL.md, and the
/// folder if nothing else is in it).
pub fn remove_skills(dir: &Path) {
    for (name, _) in SKILLS {
        let folder = dir.join("skills").join(name);
        let _ = std::fs::remove_file(folder.join("SKILL.md"));
        let _ = std::fs::remove_dir(&folder);
    }
}

pub fn install(agent: &str) -> Result<String, String> {
    match agent_id(agent) {
        Some("antigravity") => install_antigravity(&antigravity_dir()),
        Some("codex") => install_codex(&codex_dir()),
        Some(_) => install_claude(&claude_dir()),
        None => Err(format!(
            "unknown agent {agent:?} (known: {})",
            KNOWN.join(", ")
        )),
    }
}

/// Brings Ringmaster's hooks in Claude Code's settings up to date when an
/// older version installed them (a hook event added since). Never adds
/// them where they weren't installed. Some(what it did) when it wrote.
pub fn refresh_hooks() -> Result<Option<String>, String> {
    refresh_hooks_in(&claude_dir())
}

fn refresh_hooks_in(dir: &Path) -> Result<Option<String>, String> {
    let skills = refresh_skills_in(dir)?;
    let hooks = refresh_settings_in(dir)?;
    Ok(match (skills, hooks) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    })
}

/// Where Ringmaster's skills are installed (any of them), writes the ones
/// missing or older than this version's, so an update brings new skills
/// without `ring integration install` again. Never adds them elsewhere.
fn refresh_skills_in(dir: &Path) -> Result<Option<String>, String> {
    let file = |name: &str| dir.join("skills").join(name).join("SKILL.md");
    if !SKILLS.iter().any(|(name, _)| file(name).exists()) {
        return Ok(None);
    }
    let stale: Vec<&str> = SKILLS
        .iter()
        .filter(|(name, text)| std::fs::read_to_string(file(name)).ok().as_deref() != Some(*text))
        .map(|(name, _)| *name)
        .collect();
    if stale.is_empty() {
        return Ok(None);
    }
    write_skills(dir)?;
    Ok(Some(format!("updated skills: {}", stale.join(", "))))
}

fn refresh_settings_in(dir: &Path) -> Result<Option<String>, String> {
    let path = dir.join("settings.json");
    if !path.exists() {
        return Ok(None);
    }
    let settings = read_settings(&path)?;
    let has = |event: &str| {
        settings["hooks"][event]
            .as_array()
            .is_some_and(|a| a.iter().any(is_ours))
    };
    let installed = HOOKS.iter().any(|(e, _, _)| has(e));
    let script = dir.join("hooks").join(SCRIPT);
    // A script from an older Ringmaster: the current one (same events).
    let old_script = installed
        && script.exists()
        && std::fs::read_to_string(&script).is_ok_and(|t| t != SCRIPT_BODY);
    if old_script {
        std::fs::write(&script, SCRIPT_BODY).map_err(|e| format!("{}: {e}", script.display()))?;
    }
    if !installed || HOOKS.iter().all(|(e, _, _)| has(e)) {
        return Ok(old_script.then(|| format!("updated {}", script.display())));
    }
    let new = with_ours(settings, &script)?;
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    write_atomic(&path, &text)?;
    Ok(Some(format!(
        "updated Claude Code hooks in {}",
        path.display()
    )))
}

/// Claude Code's integration in its config folder `dir`.
fn install_claude(dir: &Path) -> Result<String, String> {
    let dir = dir.to_path_buf();
    if !dir.is_dir() {
        return Err(format!(
            "{} doesn't exist: run Claude Code once first",
            dir.display()
        ));
    }
    let script = dir.join("hooks").join(SCRIPT);
    std::fs::create_dir_all(script.parent().unwrap_or(&dir)).map_err(|e| e.to_string())?;
    std::fs::write(&script, SCRIPT_BODY).map_err(|e| format!("{}: {e}", script.display()))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    let path = dir.join("settings.json");
    let old = read_settings(&path)?;
    // Keep the user's original once, before Ringmaster ever changed it.
    let backup = dir.join("settings.json.before-ringmaster");
    if path.exists() && !backup.exists() {
        let _ = std::fs::copy(&path, &backup);
    }
    let new = with_ours(old, &script)?;
    // The status line: Ringmaster's script in front of the user's own command.
    let hooks = script.parent().unwrap_or(&dir).to_path_buf();
    let line_script = hooks.join(STATUSLINE_SCRIPT);
    let ring = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::write(&line_script, statusline_body(&ring))
        .map_err(|e| format!("{}: {e}", line_script.display()))?;
    std::fs::set_permissions(&line_script, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    let (new, original) = with_statusline(new, &line_script)?;
    if let Some(cmd) = original {
        let keep = hooks.join(STATUSLINE_ORIGINAL);
        std::fs::write(&keep, cmd).map_err(|e| format!("{}: {e}", keep.display()))?;
    }
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    write_atomic(&path, &text)?;
    let skills = write_skills(&dir)?;
    Ok(format!(
        "installed: {} and hooks in {}\nskills: {}\nNew Claude Code sessions in Ringmaster now show their status and can make Ringmaster themes, plugins and commands; the status line reports plan limits to Ringmaster's usage bar.",
        script.display(),
        path.display(),
        skills
            .iter()
            .map(|s| s.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Whether `settings` still has hooks or a status line from when the app
/// was called Silk.
fn has_legacy(settings: &Value) -> bool {
    let line = settings["statusLine"]["command"]
        .as_str()
        .is_some_and(|c| c.contains(LEGACY_STATUSLINE));
    let hooks = settings["hooks"].as_object().is_some_and(|h| {
        h.values()
            .flat_map(|l| l.as_array().into_iter().flatten())
            .flat_map(|e| e["hooks"].as_array().into_iter().flatten())
            .any(|h| {
                h["command"]
                    .as_str()
                    .is_some_and(|c| c.contains(LEGACY_SCRIPT))
            })
    });
    line || hooks
}

/// Moves a Claude Code integration installed by Silk (the app's old name)
/// to Ringmaster's: new hooks and status line (the user's own status line
/// command and the settings backup carried over), old scripts and skills
/// removed. None when there was nothing of Silk's.
pub fn migrate_from_silk() -> Result<Option<String>, String> {
    migrate_in(&claude_dir())
}

fn migrate_in(dir: &Path) -> Result<Option<String>, String> {
    let path = dir.join("settings.json");
    if !has_legacy(&read_settings(&path)?) {
        return Ok(None);
    }
    let hooks = dir.join("hooks");
    let carry = |old: &str, new: &Path| {
        let old = new.with_file_name(old);
        if old.exists() && !new.exists() {
            let _ = std::fs::rename(&old, new);
        }
    };
    carry(LEGACY_ORIGINAL, &hooks.join(STATUSLINE_ORIGINAL));
    carry(LEGACY_BACKUP, &dir.join("settings.json.before-ringmaster"));
    // Replaces every entry of ours, old names included.
    install_claude(dir)?;
    let _ = std::fs::remove_file(hooks.join(LEGACY_SCRIPT));
    let _ = std::fs::remove_file(hooks.join(LEGACY_STATUSLINE));
    let _ = std::fs::remove_file(hooks.join(LEGACY_ORIGINAL));
    for name in LEGACY_SKILLS {
        let folder = dir.join("skills").join(name);
        let _ = std::fs::remove_file(folder.join("SKILL.md"));
        let _ = std::fs::remove_dir(&folder);
    }
    Ok(Some(format!(
        "moved Silk's Claude Code hooks, status line and skills in {} to Ringmaster",
        dir.display()
    )))
}

pub fn uninstall(agent: &str) -> Result<String, String> {
    match agent_id(agent) {
        Some("antigravity") => return uninstall_antigravity(&antigravity_dir()),
        Some("codex") => return uninstall_codex(&codex_dir()),
        Some(_) => {}
        None => {
            return Err(format!(
                "unknown agent {agent:?} (known: {})",
                KNOWN.join(", ")
            ));
        }
    }
    let dir = claude_dir();
    let path = dir.join("settings.json");
    let keep = dir.join("hooks").join(STATUSLINE_ORIGINAL);
    if path.exists() {
        let original = std::fs::read_to_string(&keep).ok();
        let new = without_statusline(
            without_ours(read_settings(&path)?),
            original.as_deref().filter(|c| !c.trim().is_empty()),
        );
        let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
        write_atomic(&path, &text)?;
    }
    let _ = std::fs::remove_file(dir.join("hooks").join(SCRIPT));
    let _ = std::fs::remove_file(dir.join("hooks").join(STATUSLINE_SCRIPT));
    let _ = std::fs::remove_file(&keep);
    remove_skills(&dir);
    Ok(format!(
        "removed Ringmaster's hooks and skills from {}",
        path.display()
    ))
}

pub fn status() -> Vec<(String, bool)> {
    let path = claude_dir().join("settings.json");
    let installed = read_settings(&path).is_ok_and(|s| {
        s["hooks"].as_object().is_some_and(|h| {
            h.values()
                .flat_map(|l| l.as_array().into_iter().flatten())
                .any(is_ours)
        })
    });
    vec![
        ("claude".into(), installed),
        (
            "codex".into(),
            has_our_hooks(&codex_dir().join("hooks.json")),
        ),
        (
            "antigravity".into(),
            antigravity_installed(&antigravity_dir()),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_hooks_get_the_new_events() {
        let dir = std::env::temp_dir().join(format!("ring-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Not installed: left alone.
        std::fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say hi"}]}]}}"#,
        )
        .unwrap();
        assert_eq!(refresh_hooks_in(&dir).unwrap(), None);
        // Installed by an older version (no PermissionRequest): updated,
        // the user's own hook kept.
        let script = dir.join("hooks").join(SCRIPT);
        let mut old = with_ours(read_settings(&path).unwrap(), &script).unwrap();
        old["hooks"]
            .as_object_mut()
            .unwrap()
            .remove("PermissionRequest");
        std::fs::write(&path, old.to_string()).unwrap();
        assert!(refresh_hooks_in(&dir).unwrap().is_some());
        let new = read_settings(&path).unwrap();
        assert!(
            new["hooks"]["PermissionRequest"]
                .as_array()
                .unwrap()
                .iter()
                .any(is_ours)
        );
        assert!(new.to_string().contains("say hi"));
        // Up to date: nothing to do.
        assert_eq!(refresh_hooks_in(&dir).unwrap(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hook_input_says_what_is_asked() {
        let ask = |j: &str| hook_ask(j);
        assert_eq!(
            ask(
                r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"npm  run\n lint","description":"Lint"}}"#
            ),
            (Some("permission".into()), "Bash: npm run ; lint".into()),
            "a line break runs a second command"
        );
        let (_, msg) = ask(
            r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"cargo test\nrm -rf /tmp/example"}}"#,
        );
        let cmd = crate::agents::command_in_report(&msg).unwrap();
        assert!(
            !crate::agents::is_safe_command(&cmd, &["cargo test".into()]),
            "{cmd}"
        );
        assert_eq!(
            ask(
                r#"{"hook_event_name":"PermissionRequest","tool_name":"Edit","tool_input":{"file_path":"/a/b.rs"}}"#
            ),
            (Some("permission".into()), "Edit: /a/b.rs".into())
        );
        assert_eq!(
            ask(
                r#"{"hook_event_name":"PermissionRequest","tool_name":"mcp__x__y","tool_input":{}}"#
            ),
            (Some("permission".into()), "mcp__x__y".into())
        );
        assert_eq!(
            ask(
                r#"{"hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission to use Bash"}"#
            ),
            (
                Some("permission".into()),
                "Claude needs your permission to use Bash".into()
            )
        );
        // A question is blocked, but not a permission.
        assert_eq!(
            ask(
                r#"{"hook_event_name":"Notification","notification_type":"elicitation_dialog","message":"Pick one"}"#
            ),
            (None, "Pick one".into())
        );
        assert_eq!(ask("not json"), (None, String::new()));
        let long = format!(
            r#"{{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{{"command":"{}"}}}}"#,
            "é".repeat(300)
        );
        let (_, msg) = ask(&long);
        assert_eq!(msg.chars().count(), 141, "cut at 140 with …");
        assert!(msg.ends_with('…'));
    }

    /// The installed hook script hands a permission request to `ring
    /// status --hook-input`, and falls back to plain blocked when that
    /// fails (an older ring).
    #[test]
    fn the_hook_script_reports_what_is_asked() {
        let dir = std::env::temp_dir().join(format!("ring-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join(SCRIPT);
        std::fs::write(&script, SCRIPT_BODY).unwrap();
        let fake = dir.join("ring");
        let log = dir.join("log");
        let make_fake = |fails: bool| {
            let body = format!(
                "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$*\" in *--hook-input*) cat >> '{log}'; echo >> '{log}'; exit {code};; esac\n",
                log = log.display(),
                code = u8::from(fails),
            );
            std::fs::write(&fake, body).unwrap();
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let run = |arg: &str, input: &str| {
            use std::io::Write;
            let _ = std::fs::remove_file(&log);
            let mut c = std::process::Command::new("/bin/sh")
                .arg(&script)
                .arg(arg)
                .env("RING_TERMINAL_ID", "t1")
                .env("RING_BIN_PATH", &fake)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            // It doesn't read what it doesn't need, and may be done already.
            if let Err(e) = c.stdin.take().unwrap().write_all(input.as_bytes()) {
                assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe);
            }
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success());
            assert!(
                out.stdout.is_empty(),
                "PermissionRequest reads stdout as a decision"
            );
            std::fs::read_to_string(&log).unwrap_or_default()
        };
        let req = r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash"}"#;
        make_fake(false);
        assert_eq!(
            run("blocked", req),
            format!("status blocked --app claude --hook-input\n{req}\n")
        );
        assert_eq!(run("working", "{}"), "status working --app claude\n");
        let start = r#"{"session_id":"ab-1"}"#;
        assert_eq!(
            run("idle", start),
            format!("status idle --app claude --hook-input\n{start}\n")
        );
        assert_eq!(hook_session(start), "ab-1");
        assert_eq!(hook_session(r#"{"session_id":"x; rm -rf ~"}"#), "");
        let idle = r#"{"notification_type":"idle_prompt"}"#;
        assert_eq!(
            run("notification", idle),
            "",
            "waiting for input is not blocked"
        );
        let perm = r#"{"notification_type":"permission_prompt"}"#;
        assert!(
            run("notification", perm).starts_with("status blocked --app claude --hook-input\n")
        );
        make_fake(true);
        assert!(
            run("blocked", req).ends_with("status blocked --app claude\n"),
            "an older ring still reports blocked"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn codex_hooks_install_and_remove_only_ours() {
        let dir = std::env::temp_dir().join(format!("ring-codex-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(install_codex(&dir).is_err(), "codex never ran");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hooks.json");
        std::fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"mine"}]}]}}"#,
        )
        .unwrap();
        install_codex(&dir).unwrap();
        let h = read_settings(&path).unwrap();
        assert_eq!(h["hooks"]["Stop"][0]["hooks"][0]["command"], "mine");
        assert_eq!(h["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert!(h["hooks"].get("Notification").is_none());
        assert!(
            h["hooks"]["PermissionRequest"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("ring-agent-state.sh' blocked")
        );
        assert!(has_our_hooks(&path));
        let body = std::fs::read_to_string(dir.join("hooks").join(SCRIPT)).unwrap();
        assert!(body.contains("--app codex") && !body.contains("--app claude"));
        // Again: no duplicates. Removing keeps the user's own.
        install_codex(&dir).unwrap();
        assert_eq!(read_settings(&path).unwrap(), h);
        uninstall_codex(&dir).unwrap();
        let h = read_settings(&path).unwrap();
        assert_eq!(h["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(!has_our_hooks(&path));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn antigravity_hooks_install_and_remove_only_ours() {
        let dir = std::env::temp_dir().join(format!("ring-agy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(install_antigravity(&dir).is_err(), "agy never ran");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hooks.json");
        std::fs::write(&path, r#"{"my-linter":{"PostToolUse":[{"matcher":"run_command","hooks":[{"type":"command","command":"lint"}]}]}}"#).unwrap();
        install_antigravity(&dir).unwrap();
        let h = read_settings(&path).unwrap();
        assert_eq!(
            h["my-linter"]["PostToolUse"][0]["hooks"][0]["command"],
            "lint"
        );
        let ours = &h[AGY_ENTRY];
        assert!(
            ours["Stop"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("ring-agent-state.sh' done")
        );
        assert_eq!(ours["PostToolUse"][0]["matcher"], "*");
        assert!(
            ours.get("PreToolUse").is_none(),
            "never a permission decision"
        );
        assert!(antigravity_installed(&dir));
        // The script prints {} and nothing else, in or out of Ringmaster.
        let script = dir.join("ringmaster").join(AGY_SCRIPT);
        let out = std::process::Command::new("/bin/sh")
            .arg(&script)
            .arg("working")
            .env_remove("RING_TERMINAL_ID")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"{}\n");
        // Installing again changes nothing; removing keeps the user's.
        install_antigravity(&dir).unwrap();
        assert_eq!(read_settings(&path).unwrap(), h);
        uninstall_antigravity(&dir).unwrap();
        let h = read_settings(&path).unwrap();
        assert!(h.get(AGY_ENTRY).is_none() && h.get("my-linter").is_some());
        assert!(!script.exists());
        assert!(!antigravity_installed(&dir));
        assert_eq!(agent_id("agy"), Some("antigravity"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_hook_script_is_replaced_at_launch() {
        let dir = std::env::temp_dir().join(format!("ring-oldscript-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("hooks")).unwrap();
        let script = dir.join("hooks").join(SCRIPT);
        let settings = with_ours(json!({}), &script).unwrap();
        std::fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        assert!(refresh_hooks_in(&dir).unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&script).unwrap(), SCRIPT_BODY);
        assert_eq!(refresh_hooks_in(&dir).unwrap(), None, "up to date");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn status_line_wraps_and_restores_the_users() {
        let script = Path::new("/h/hooks/ring-statusline.sh");
        // None before: Ringmaster's, then none again.
        let (with, orig) = with_statusline(json!({"model": "opus"}), script).unwrap();
        assert_eq!(orig, None);
        assert!(statusline_is_ours(&with));
        let back = without_statusline(with, None);
        assert_eq!(back, json!({"model": "opus"}));
        // The user's own: kept aside (once), other keys stay, put back.
        let mine = json!({"statusLine": {"type": "command", "command": "~/bar.sh", "padding": 1}});
        let (with, orig) = with_statusline(mine.clone(), script).unwrap();
        assert_eq!(orig.as_deref(), Some("~/bar.sh"));
        assert_eq!(with["statusLine"]["padding"], 1);
        let (again, orig2) = with_statusline(with.clone(), script).unwrap();
        assert_eq!(orig2, None, "installing twice doesn't lose the original");
        assert_eq!(again, with);
        assert_eq!(without_statusline(with, Some("~/bar.sh")), mine);
        // Someone else's status line is never removed.
        assert_eq!(without_statusline(mine.clone(), None), mine);
    }

    #[test]
    fn status_line_script_finds_ring_without_the_env() {
        let dir = std::env::temp_dir().join(format!("ring-sl-{}", std::process::id()));
        let usage = dir.join("usage");
        std::fs::create_dir_all(&dir).unwrap();
        // A stand-in ring: proves it ran by writing a file.
        let fake = dir.join("ring it");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\ncat > '{}/got'\necho line\n", dir.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = dir.join(STATUSLINE_SCRIPT);
        let run = |script: &Path| {
            use std::io::Write;
            let mut c = std::process::Command::new("/bin/sh")
                .arg(script)
                .env_remove("RING_BIN_PATH")
                .env("RING_USAGE_DIR", &usage)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            c.stdin.take().unwrap().write_all(b"{}").unwrap();
            String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout).into_owned()
        };
        std::fs::write(&script, statusline_body(&fake)).unwrap();
        assert_eq!(run(&script), "line\n", "ring runs without the env");
        assert!(dir.join("got").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn moves_a_silk_install_to_ringmaster() {
        let dir = std::env::temp_dir().join(format!("ring-migrate-{}", std::process::id()));
        let hooks = dir.join("hooks");
        std::fs::create_dir_all(dir.join("skills").join("silk-theme")).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(dir.join("skills/silk-theme/SKILL.md"), "old").unwrap();
        std::fs::write(hooks.join(LEGACY_SCRIPT), "old").unwrap();
        std::fs::write(hooks.join(LEGACY_STATUSLINE), "old").unwrap();
        std::fs::write(hooks.join(LEGACY_ORIGINAL), "~/my-bar.sh").unwrap();
        let old = json!({
            "model": "opus",
            "statusLine": {"type": "command", "command": format!("'{}'", hooks.join(LEGACY_STATUSLINE).display())},
            "hooks": {
                "Stop": [
                    {"hooks": [{"type": "command", "command": "say done"}]},
                    {"hooks": [{"type": "command", "command": format!("'{}' done", hooks.join(LEGACY_SCRIPT).display())}]}
                ]
            }
        });
        std::fs::write(dir.join("settings.json"), old.to_string()).unwrap();
        assert!(migrate_in(&dir).unwrap().is_some());
        let new = read_settings(&dir.join("settings.json")).unwrap();
        let text = new.to_string();
        assert!(!text.contains("silk"), "nothing of Silk's left: {text}");
        assert!(text.contains(SCRIPT) && text.contains(STATUSLINE_SCRIPT));
        assert!(text.contains("say done"), "the user's own hook stays");
        assert_eq!(new["model"], "opus");
        assert_eq!(
            std::fs::read_to_string(hooks.join(STATUSLINE_ORIGINAL)).unwrap(),
            "~/my-bar.sh",
            "the user's status line is carried over"
        );
        assert!(!hooks.join(LEGACY_SCRIPT).exists() && !hooks.join(LEGACY_ORIGINAL).exists());
        assert!(!dir.join("skills/silk-theme").exists());
        assert!(dir.join("skills/ringmaster-theme/SKILL.md").exists());
        assert!(migrate_in(&dir).unwrap().is_none(), "only once");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn merges_and_removes_only_our_hooks() {
        let mine = json!({
            "model": "opus",
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}
        });
        let script = Path::new("/h/.claude/hooks/ring-agent-state.sh");
        let with = with_ours(mine.clone(), script).unwrap();
        let stop = with["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "the user's hook stays");
        assert_eq!(with["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert!(
            stop[1]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("ring-agent-state.sh' done")
        );
        // Installing twice doesn't duplicate.
        let twice = with_ours(with.clone(), script).unwrap();
        assert_eq!(twice, with);
        // Key order is kept (model first).
        assert_eq!(with.as_object().unwrap().keys().next().unwrap(), "model");
        assert_eq!(without_ours(with), mine);
        assert_eq!(
            without_ours(with_ours(json!({}), script).unwrap()),
            json!({})
        );
        assert!(with_ours(json!([]), script).is_err());
    }

    #[test]
    fn skills_install_and_remove_only_ours() {
        let dir = std::env::temp_dir().join(format!("ring-skills-{}", std::process::id()));
        let theirs = dir.join("skills").join("other");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("SKILL.md"), "x").unwrap();
        let made = write_skills(&dir).unwrap();
        assert_eq!(made.len(), SKILLS.len());
        for (name, text) in SKILLS {
            let got =
                std::fs::read_to_string(dir.join("skills").join(name).join("SKILL.md")).unwrap();
            assert_eq!(&got, text);
            // Agents find a skill by its frontmatter name.
            assert!(text.starts_with(&format!("---\nname: {name}\n")), "{name}");
        }
        remove_skills(&dir);
        for (name, _) in SKILLS {
            assert!(!dir.join("skills").join(name).exists());
        }
        assert!(theirs.join("SKILL.md").exists(), "other skills stay");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The first ```toml block of a skill.
    fn toml_block(skill: &str) -> String {
        toml_blocks(skill).remove(0)
    }

    /// Every ```toml block of a skill, in order.
    fn toml_blocks(skill: &str) -> Vec<String> {
        let text = SKILLS.iter().find(|(n, _)| *n == skill).unwrap().1;
        text.split("```toml\n")
            .skip(1)
            .map(|b| b[..b.find("```").unwrap()].to_string())
            .collect()
    }

    #[test]
    fn launch_brings_new_skills_only_where_installed() {
        let d = std::env::temp_dir().join(format!("ring-skill-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(refresh_skills_in(&d).unwrap(), None, "never installed");
        assert!(!d.join("skills").exists());
        // An older version installed one skill, with older text.
        let old = d.join("skills").join(SKILLS[0].0);
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("SKILL.md"), "old").unwrap();
        let did = refresh_skills_in(&d).unwrap().unwrap();
        assert!(did.contains("ringmaster-orchestrate"), "{did}");
        for (name, text) in SKILLS {
            let got =
                std::fs::read_to_string(d.join("skills").join(name).join("SKILL.md")).unwrap();
            assert_eq!(&got, text);
        }
        assert_eq!(refresh_skills_in(&d).unwrap(), None, "up to date");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn skill_examples_are_valid() {
        let m = crate::daemon::plugins::parse(&toml_block("ringmaster-plugin")).unwrap();
        assert_eq!(m.id, "me.tools");
        assert_eq!(m.actions.len(), 1);
        assert_eq!(m.events[0].on, "agent.blocked");
        crate::config::check_theme_file(&toml_block("ringmaster-theme")).unwrap();
        let blocks = toml_blocks("ringmaster-commands");
        let dir = std::env::temp_dir().join(format!("ring-skill-qc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("commands.toml"), &blocks[0]).unwrap();
        let commands = crate::quickcmd::load_from(&dir.join("commands.toml")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(commands[0].open, crate::quickcmd::Open::Split);
        let preset = crate::presets::parse(&blocks[1], "x").unwrap();
        assert_eq!(preset.tabs[0].panes, ["claude", "codex"]);
    }

    #[test]
    fn cli_link_replaces_links_not_files() {
        let d = std::env::temp_dir().join(format!("ring-cli-{}", std::process::id()));
        let link = d.join("bin").join("ringmaster");
        let (a, b) = (d.join("a"), d.join("b"));
        assert!(link_cli(&link, &a).unwrap().contains("->"));
        assert_eq!(std::fs::read_link(&link).unwrap(), a);
        assert!(link_cli(&link, &a).unwrap().contains("already"));
        link_cli(&link, &b).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            b,
            "an old link is replaced"
        );
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "mine").unwrap();
        assert!(link_cli(&link, &a).is_err(), "a real file stays");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
        let _ = std::fs::remove_dir_all(d);
    }
}
