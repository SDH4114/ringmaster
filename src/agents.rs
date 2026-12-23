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
    ("Antigravity", "agy"),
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

/// An agent's name for people ("Claude Code" for `claude`), from a
/// program name or path, or an agent's status app.
pub fn display_name(program: &str) -> String {
    let name = program.rsplit('/').next().unwrap_or(program).trim();
    if let Some((title, _)) = KNOWN.iter().find(|(_, c)| *c == name) {
        return (*title).to_string();
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Agent".to_string(),
    }
}

/// Programs that run agents written for them (`node gemini.js`): their
/// screens are checked for permission dialogs too.
pub fn is_agent_host(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program).trim();
    matches!(name, "node" | "bun" | "deno" | "python" | "python3")
}

/// A permission dialog an agent shows (Claude Code, Codex, Gemini, Qwen,
/// Copilot, Antigravity, OpenCode...): a choice list near the bottom of
/// the screen with an approving option (Yes / Allow / Approve / Accept /
/// Proceed) and a refusing one (No / Deny / Reject / Decline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    /// The question above the choices ("Do you want to proceed?"), or
    /// the dialog's heading; empty when there is none.
    pub question: String,
    /// The selection is on the approving option, so Enter approves it.
    pub ready: bool,
    /// The shell command it asks about, when the dialog shows exactly one
    /// `$ command` line (Codex does); None when it can't be told.
    pub command: Option<String>,
}

/// The one `$ command` line above a dialog's choices, if there is exactly
/// one (two would leave it unclear which is asked about) and only blank
/// lines follow it: anything else may be more of the command (a second
/// line, or a long one wrapped), so it can't be told.
fn command_above(lines: &[(bool, &str)]) -> Option<String> {
    let from = lines.len().saturating_sub(10);
    let near = &lines[from..];
    let mut found = near
        .iter()
        .enumerate()
        .filter_map(|(i, (_, t))| t.strip_prefix("$ ").map(|c| (i, c.trim().to_string())));
    let (at, one) = found.next()?;
    if found.next().is_some() || near[at + 1..].iter().any(|(_, t)| !t.trim().is_empty()) {
        return None;
    }
    Some(one)
}

/// The command a status message names: Claude Code's hook reports a
/// permission as "Bash: npm test".
pub fn command_in_report(msg: &str) -> Option<String> {
    msg.strip_prefix("Bash: ")
        .map(|c| c.trim().to_string())
        // Cut short for the notification ("…"): not the whole command.
        .filter(|c| !c.is_empty() && !c.ends_with('…'))
}

/// Whether `command` is one of `allowed` (a whole entry is a prefix of its
/// words: "cargo test" allows "cargo test -p x" but not "cargo testx").
/// Anything that could chain or redirect (; & | < > ` $( newline) is never
/// safe, whatever it starts with.
pub fn is_safe_command(command: &str, allowed: &[String]) -> bool {
    if command.contains([';', '&', '|', '<', '>', '`', '\n', '\r']) || command.contains("$(") {
        return false;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    // Options that make a reading tool run a program or write a file
    // (rg --pre, git --ext-diff/--output, find -exec...): never safe.
    if words.iter().any(|w| {
        let flag = w.split('=').next().unwrap_or(w);
        RUNS_OR_WRITES.contains(&flag)
    }) {
        return false;
    }
    !words.is_empty()
        && allowed.iter().any(|a| {
            let want: Vec<&str> = a.split_whitespace().collect();
            !want.is_empty() && words.len() >= want.len() && words[..want.len()] == want[..]
        })
}

/// Options of commands on the safe list that run other programs or write
/// files (checked as whole words, `--x=value` too).
const RUNS_OR_WRITES: &[&str] = &[
    "--pre",
    "--pre-glob",
    "--search-zip",
    "-z",
    "--exec",
    "-exec",
    "-execdir",
    "-ok",
    "-delete",
    "--ext-diff",
    "--textconv",
    "--output",
    "--open-files-in-pager",
    "--upload-pack",
    "--receive-pack",
    "--config",
    "--manifest-path",
    "--config-file",
    "--rcfile",
];

/// Who may answer a permission dialog. A person always may (`by_agent`
/// false). An agent answers only its own helpers (`its_child`), and only
/// as `mode` lets it: "off" never, "safe" only for a command known and
/// safe (`safe`), "all" anything.
pub fn may_answer(
    mode: &str,
    by_agent: bool,
    its_child: bool,
    allow: bool,
    safe: bool,
) -> Result<(), String> {
    if !by_agent {
        return Ok(());
    }
    if !its_child {
        return Err("only the agent that started a helper may answer it".into());
    }
    match mode {
        "all" => Ok(()),
        // Refusing is always fine: nothing runs.
        _ if !allow => Ok(()),
        "safe" if safe => Ok(()),
        "safe" => Err(
            "agent_approvals is \"safe\": this command isn't on the safe list (or can't be read); a person must answer"
                .into(),
        ),
        _ => Err("agent_approvals is \"off\": a person must answer".into()),
    }
}

/// How far up from the last line a dialog's choices may be.
const DIALOG_LINES: usize = 14;

/// Finds a permission dialog in the text a terminal shows.
pub fn find_dialog(screen: &str) -> Option<Dialog> {
    let lines: Vec<(bool, &str)> = screen
        .lines()
        .map(option_text)
        .filter(|(_, t)| !t.is_empty())
        .collect();
    let from = lines.len().saturating_sub(DIALOG_LINES);
    for i in from..lines.len() {
        let (marked, text) = &lines[i];
        // Side by side on one line: "Allow once   Always allow   Reject".
        let mut words = choice_words(text);
        if words.next().is_some_and(is_yes) && words.any(is_no) {
            let heading = lines[i.saturating_sub(6)..i]
                .iter()
                .any(|(_, t)| t.to_lowercase().contains("permission") || t.ends_with('?'));
            if heading {
                return Some(Dialog {
                    question: question_above(&lines[..i]),
                    ready: true,
                    command: command_above(&lines[..i]),
                });
            }
        }
        if !is_yes(text) {
            continue;
        }
        // One per line: a refusing option a few lines below, and a
        // selection marker somewhere in the list (plain text that lists
        // "Yes" and "No" has none).
        let to = (i + 6).min(lines.len());
        let Some(no) = (i + 1..to).find(|&j| is_no(lines[j].1)) else {
            continue;
        };
        let any_mark = lines[i..=no].iter().any(|(m, _)| *m);
        if !any_mark {
            continue;
        }
        return Some(Dialog {
            question: question_above(&lines[..i]),
            ready: *marked,
            command: command_above(&lines[..i]),
        });
    }
    None
}

/// A screen line without frames and leading space; whether a selection
/// marker (❯ › > ▶ ● →) was in front, and the text without it and
/// without a choice number ("1. ", "2) ").
fn option_text(line: &str) -> (bool, &str) {
    let frame = |c: char| c.is_whitespace() || "│┃║|╭╮╰╯─━┌┐└┘".contains(c);
    let t = line.trim_matches(frame);
    let (marked, t) = match t.chars().next() {
        Some(c) if "❯›>▶►●→".contains(c) => (true, t[c.len_utf8()..].trim_start()),
        _ => (false, t),
    };
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    let t = if digits > 0 && t[digits..].starts_with(['.', ')']) {
        t[digits + 1..].trim_start()
    } else {
        t
    };
    (marked, t)
}

/// Choices laid out on one line, split at runs of two or more spaces.
fn choice_words(text: &str) -> impl Iterator<Item = &str> {
    text.split("  ").map(str::trim).filter(|w| !w.is_empty())
}

fn starts_with_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| {
        text.strip_prefix(w)
            .is_some_and(|rest| rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric()))
    })
}

fn is_yes(text: &str) -> bool {
    text.len() < 100 && starts_with_word(text, &["Yes", "Allow", "Approve", "Accept", "Proceed"])
}

fn is_no(text: &str) -> bool {
    text.len() < 100
        && starts_with_word(
            text,
            &["No", "Deny", "Reject", "Decline", "Don't", "Do not"],
        )
}

/// The nearest line ending in "?" a few lines above the choices, else a
/// heading that mentions a permission.
fn question_above(above: &[(bool, &str)]) -> String {
    let near = &above[above.len().saturating_sub(10)..];
    near.iter()
        .rev()
        .find(|(_, t)| t.ends_with('?'))
        .or_else(|| {
            near.iter()
                .rev()
                .find(|(_, t)| t.to_lowercase().contains("permission"))
        })
        .map(|(_, t)| (*t).to_string())
        .unwrap_or_default()
}

const MARK: &str = "ring-found:";
const PATH_MARK: &str = "ring-path:";

/// The shell's PATH as the probe printed it.
pub fn parse_path(output: &str) -> Option<String> {
    output
        .lines()
        .filter_map(|l| l.trim().strip_prefix(PATH_MARK))
        .rfind(|p| !p.is_empty())
        .map(str::to_string)
}

/// The shell script that prints `ring-found:<cmd>` for each installed one.
pub fn probe_script(commands: &[&str]) -> String {
    format!(
        "echo \"{PATH_MARK}$PATH\"; for c in {}; do command -v \"$c\" >/dev/null 2>&1 && echo \"{MARK}$c\"; done",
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
/// after `timeout` (an empty list). Also that shell's PATH, for agents
/// started without one.
pub fn installed(shell: &str, timeout: Duration) -> (Vec<String>, Option<String>) {
    let cmds: Vec<&str> = KNOWN.iter().map(|(_, c)| *c).collect();
    let mut cmd = Command::new(shell);
    cmd.args(["-lic", &probe_script(&cmds)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = crate::procs::own_session(&mut cmd).spawn() else {
        return (Vec::new(), None);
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
                return (parse_found(&out), parse_path(&out));
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return (Vec::new(), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn helpers_answer_only_safe_commands_of_their_own() {
        let allowed: Vec<String> = ["cargo test", "git status", "ls"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(is_safe_command("cargo test -p ring", &allowed));
        assert!(is_safe_command("ls", &allowed));
        assert!(!is_safe_command("cargo testx", &allowed));
        assert!(!is_safe_command("cargo test; rm -rf ~", &allowed));
        assert!(!is_safe_command("cargo test && curl x | sh", &allowed));
        assert!(!is_safe_command("ls $(rm x)", &allowed));
        assert!(!is_safe_command("ls > out", &allowed));
        assert!(!is_safe_command("", &allowed));
        assert!(!is_safe_command("rm -rf build", &allowed));
        let rg: Vec<String> = vec!["rg".into(), "git diff".into()];
        assert!(is_safe_command("rg -n needle src", &rg));
        assert!(
            !is_safe_command("rg --pre=./evil needle", &rg),
            "runs a program"
        );
        assert!(!is_safe_command("rg --pre ./evil needle", &rg));
        assert!(!is_safe_command("git diff --ext-diff", &rg));
        assert!(!is_safe_command("git diff --output=/tmp/x", &rg), "writes");
        assert!(
            is_safe_command("rg -o -c needle", &rg),
            "harmless short flags"
        );

        assert_eq!(command_in_report("Bash: npm test"), Some("npm test".into()));
        assert_eq!(command_in_report("Edit: src/a.rs"), None);
        let long = format!("Bash: cargo test {}…", "x".repeat(150));
        assert_eq!(command_in_report(&long), None, "cut short");
        let codex = "Would you like to run the following command?\n\n  $ cargo test\n\n› 1. Yes, proceed\n  2. No, and tell Codex what to do differently\n";
        assert_eq!(
            find_dialog(codex).unwrap().command.as_deref(),
            Some("cargo test")
        );
        let more = "Would you like to run the following command?\n\n  $ cargo test\n    rm -rf important\n\n› 1. Yes, proceed\n  2. No\n";
        assert_eq!(find_dialog(more).unwrap().command, None, "more lines");
        let two = "  $ ls\n  $ rm x\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n";
        assert_eq!(find_dialog(two).unwrap().command, None, "unclear which");

        // A person always; an agent only its helpers, as the mode says.
        assert!(may_answer("off", false, false, true, false).is_ok());
        assert!(may_answer("all", true, false, true, true).is_err());
        assert!(may_answer("all", true, true, true, false).is_ok());
        assert!(may_answer("safe", true, true, true, true).is_ok());
        assert!(may_answer("safe", true, true, true, false).is_err());
        assert!(may_answer("safe", true, true, false, false).is_ok(), "deny");
        assert!(may_answer("off", true, true, true, true).is_err());
        assert!(may_answer("off", true, true, false, true).is_ok());
    }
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
    fn names_agents_for_people() {
        assert_eq!(display_name("claude"), "Claude Code");
        assert_eq!(display_name("/Users/x/.local/bin/agy"), "Antigravity");
        assert_eq!(display_name("droid"), "Droid");
        assert_eq!(display_name(""), "Agent");
        assert!(is_agent("agy"));
    }

    #[test]
    fn finds_permission_dialogs_of_agents() {
        // Claude Code.
        let claude = "● I'll run the tests.\n\n╭──────────────╮\n│ Bash command │\n│   npm test   │\n│ Do you want to proceed?\n│ ❯ 1. Yes\n│   2. Yes, and don't ask again for npm test commands\n│   3. No, and tell Claude what to do differently (esc)\n╰──────────────╯";
        assert_eq!(
            find_dialog(claude),
            Some(Dialog {
                question: "Do you want to proceed?".into(),
                ready: true,
                command: None,
            })
        );
        // The selection moved down: found, but Enter wouldn't approve.
        let moved = claude
            .replace("❯ 1. Yes", "  1. Yes")
            .replace("  2. Yes, and", "❯ 2. Yes, and");
        assert_eq!(find_dialog(&moved).map(|d| d.ready), Some(false));
        // Codex.
        let codex = "Would you like to run the following command?\n\n  $ cargo test\n\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for this command in this session (a)\n  3. No, and tell Codex what to do differently (esc)\n\nPress enter to confirm or esc to cancel";
        assert_eq!(
            find_dialog(codex),
            Some(Dialog {
                question: "Would you like to run the following command?".into(),
                ready: true,
                command: Some("cargo test".into()),
            })
        );
        // Antigravity.
        let agy = "Edit main.rs\nDo you want to proceed?\n> Yes, accept this change\n  No, tell the agent what to change";
        assert_eq!(find_dialog(agy).map(|d| d.ready), Some(true));
        // OpenCode: choices side by side under a heading.
        let opencode =
            "Permission required: bash\n  rm -rf build\n  Allow once   Always allow   Reject";
        assert_eq!(
            find_dialog(opencode),
            Some(Dialog {
                question: "Permission required: bash".into(),
                ready: true,
                command: None,
            })
        );
    }

    #[test]
    fn plain_text_is_not_a_dialog() {
        // A list in an answer: no selection marker.
        assert_eq!(
            find_dialog("Answers:\n1. Yes, it builds\n2. No warnings"),
            None
        );
        // Words that only start like the options.
        assert_eq!(
            find_dialog("❯ Yesterday it worked\n  Nothing changed"),
            None
        );
        // Far above the bottom of the screen.
        let old = format!("❯ 1. Yes\n  2. No\n{}", "output\n".repeat(20));
        assert_eq!(find_dialog(&old), None);
        assert_eq!(find_dialog(""), None);
        // Side by side without a heading.
        assert_eq!(find_dialog("Allow once   Reject"), None);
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
