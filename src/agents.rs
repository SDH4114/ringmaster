//! Coding agents the "+" menu can start (like herdr-app's "Start an
//! agent"): a known list, and which of them are installed. Ringmaster.app gets
//! launchd's short PATH, so the check runs the user's login shell once.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// (menu name, command).
pub const KNOWN: &[(&str, &str)] = &[
    ("Claude Code", "claude"),
    ("Codex", "codex"),
    ("OpenCode", "opencode"),
    ("Pi", "pi"),
    ("Cursor", "cursor-agent"),
    ("Gemini CLI", "gemini"),
    ("Copilot", "copilot"),
    ("Amp", "amp"),
    ("Goose", "goose"),
    ("Qwen Code", "qwen"),
    ("Kimi", "kimi"),
];

/// The first this many are listed even when not installed (greyed out);
/// the others only when they are.
pub const ALWAYS_LISTED: usize = 5;

/// Agent programs besides `KNOWN`'s commands (process names).
const ALSO: &[&str] = &[
    "agent", "crush", "aider", "kiro-cli", "grok", "qodercli", "hermes", "droid", "auggie", "cline",
];

/// Whether a program (a process name or path) is a coding agent.
pub fn is_agent(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program).trim();
    KNOWN.iter().any(|(_, c)| *c == name) || ALSO.contains(&name)
}

const MARK: &str = "ring-found:";

/// The shell script that prints `ring-found:<cmd>` for each installed one.
pub fn probe_script(commands: &[&str]) -> String {
    format!(
        "for c in {}; do command -v \"$c\" >/dev/null 2>&1 && echo \"{MARK}$c\"; done",
        commands.join(" ")
    )
}

/// The commands the probe found (other output, e.g. from .zshrc, ignored).
pub fn parse_found(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| l.trim().strip_prefix(MARK))
        .map(str::to_string)
        .collect()
}

/// Which `KNOWN` commands the user's shell can run (`shell`: path of a
/// POSIX shell; interactive + login so PATH from .zshrc counts). Gives up
/// after `timeout` (an empty list).
pub fn installed(shell: &str, timeout: Duration) -> Vec<String> {
    let cmds: Vec<&str> = KNOWN.iter().map(|(_, c)| *c).collect();
    let Ok(mut child) = Command::new(shell)
        .args(["-lic", &probe_script(&cmds)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let mut out = String::new();
                if let Some(mut so) = child.stdout.take() {
                    use std::io::Read;
                    let _ = so.read_to_string(&mut out);
                }
                return parse_found(&out);
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_agent_programs() {
        assert!(is_agent("claude"));
        assert!(is_agent("/usr/local/bin/codex"));
        assert!(is_agent("cursor-agent"));
        assert!(!is_agent("zsh"));
        assert!(!is_agent("vim"));
        assert!(!is_agent(""));
    }

    #[test]
    fn parses_only_marked_lines() {
        let out = "welcome to zsh\nring-found:claude\n  ring-found:codex \nnoise\n";
        assert_eq!(parse_found(out), ["claude", "codex"]);
    }

    #[test]
    fn probe_finds_real_commands() {
        // `sh` and `ls` exist everywhere; the made-up one doesn't.
        let script = probe_script(&["sh", "ring-no-such-command", "ls"]);
        let out = Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let found = parse_found(&String::from_utf8_lossy(&out.stdout));
        assert_eq!(found, ["sh", "ls"]);
    }
}
