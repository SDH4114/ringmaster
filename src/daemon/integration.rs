//! Agent integrations: make agents report their status to Silk without
//! them knowing about OSC 7501. `silk integration install claude` adds
//! Claude Code hooks that run `silk status <state>` for the terminal the
//! agent runs in ($SILK_TERMINAL_ID). Outside Silk the hook does nothing.
//!
//! Claude Code events → status:
//!   SessionStart → idle, UserPromptSubmit / PreToolUse / PostToolUse →
//!   working, Notification (a permission or question prompt) → blocked,
//!   Stop → done, SessionEnd → clear.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Every hook entry Silk writes runs this script (so uninstall finds them).
pub const SCRIPT: &str = "silk-agent-state.sh";

const SCRIPT_BODY: &str = r#"#!/bin/sh
# Installed by `silk integration install claude`. Reports Claude Code's
# state to the Silk terminal it runs in; does nothing outside Silk.
[ -n "$SILK_TERMINAL_ID" ] && [ -x "$SILK_BIN_PATH" ] || exit 0
state="$1"
if [ "$state" = notification ]; then
  # Only prompts that wait for a person; "waiting for your input" is idle.
  input=$(cat)
  case "$input" in
    *permission*|*Permission*|*approve*|*question*|*elicitation*) state=blocked ;;
    *) exit 0 ;;
  esac
fi
"$SILK_BIN_PATH" status "$state" --app claude >/dev/null 2>&1
exit 0
"#;

/// (Claude Code event, matcher, argument for the script).
const HOOKS: &[(&str, Option<&str>, &str)] = &[
    ("SessionStart", None, "idle"),
    ("UserPromptSubmit", None, "working"),
    ("PreToolUse", Some("*"), "working"),
    ("PostToolUse", Some("*"), "working"),
    ("Notification", None, "notification"),
    ("Stop", None, "done"),
    ("SessionEnd", None, "clear"),
];

pub const KNOWN: &[&str] = &["claude"];

/// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude"))
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hs| {
        hs.iter()
            .any(|h| h["command"].as_str().is_some_and(|c| c.contains(SCRIPT)))
    })
}

/// `settings` with Silk's hook entries removed (others untouched).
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

/// `settings` with Silk's hook entries (replacing older ones of ours).
pub fn with_ours(settings: Value, script: &Path) -> Result<Value, String> {
    let mut settings = without_ours(settings);
    let obj = settings
        .as_object_mut()
        .ok_or("settings.json is not a JSON object")?;
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks
        .as_object_mut()
        .ok_or("\"hooks\" in settings.json is not an object")?;
    let quoted = format!("'{}'", script.to_string_lossy().replace('\'', "'\\''"));
    for (event, matcher, arg) in HOOKS {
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
    let tmp = path.with_extension("json.silk-tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn install(agent: &str) -> Result<String, String> {
    if agent != "claude" {
        return Err(format!(
            "unknown agent {agent:?} (known: {})",
            KNOWN.join(", ")
        ));
    }
    let dir = claude_dir();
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
    // Keep the user's original once, before Silk ever changed it.
    let backup = dir.join("settings.json.before-silk");
    if path.exists() && !backup.exists() {
        let _ = std::fs::copy(&path, &backup);
    }
    let new = with_ours(old, &script)?;
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
    write_atomic(&path, &text)?;
    Ok(format!(
        "installed: {} and hooks in {}\nNew Claude Code sessions in Silk now show their status.",
        script.display(),
        path.display()
    ))
}

pub fn uninstall(agent: &str) -> Result<String, String> {
    if agent != "claude" {
        return Err(format!(
            "unknown agent {agent:?} (known: {})",
            KNOWN.join(", ")
        ));
    }
    let dir = claude_dir();
    let path = dir.join("settings.json");
    if path.exists() {
        let new = without_ours(read_settings(&path)?);
        let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())? + "\n";
        write_atomic(&path, &text)?;
    }
    let _ = std::fs::remove_file(dir.join("hooks").join(SCRIPT));
    Ok(format!("removed Silk's hooks from {}", path.display()))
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
    vec![("claude".into(), installed)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_removes_only_our_hooks() {
        let mine = json!({
            "model": "opus",
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}
        });
        let script = Path::new("/h/.claude/hooks/silk-agent-state.sh");
        let with = with_ours(mine.clone(), script).unwrap();
        let stop = with["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2, "the user's hook stays");
        assert_eq!(with["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert!(
            stop[1]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("silk-agent-state.sh' done")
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
}
