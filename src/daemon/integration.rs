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

pub const KNOWN: &[&str] = &["claude"];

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
    if agent != "claude" {
        return Err(format!(
            "unknown agent {agent:?} (known: {})",
            KNOWN.join(", ")
        ));
    }
    install_claude(&claude_dir())
}

/// Brings Ringmaster's hooks in Claude Code's settings up to date when an
/// older version installed them (a hook event added since). Never adds
/// them where they weren't installed. Some(what it did) when it wrote.
pub fn refresh_hooks() -> Result<Option<String>, String> {
    refresh_hooks_in(&claude_dir())
}

fn refresh_hooks_in(dir: &Path) -> Result<Option<String>, String> {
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
    if !installed || HOOKS.iter().all(|(e, _, _)| has(e)) {
        return Ok(None);
    }
    let script = dir.join("hooks").join(SCRIPT);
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
    if agent != "claude" {
        return Err(format!(
            "unknown agent {agent:?} (known: {})",
            KNOWN.join(", ")
        ));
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
    vec![("claude".into(), installed)]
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
