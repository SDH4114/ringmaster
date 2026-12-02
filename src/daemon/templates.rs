//! Agent templates (as in herdr-core): `~/.config/ringmaster/templates/<name>.md`
//! saves a command and a role; `ring run --bg reviewer "task"` starts the
//! agent and sends it the role plus the task once it's ready.
//!
//! ```markdown
//! ---
//! description: Read-only code review.
//! command: claude
//! ready: quiet          (optional: wait for quiet output, not a status report)
//! submit: enter         (optional keys that submit a message)
//! paste_gap_ms: 100     (optional pause before submitting)
//! ---
//! You are a focused review agent...
//! ```

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    pub name: String,
    pub description: String,
    pub command: String,
    /// Wait for quiet output instead of an OSC 7501 status report.
    pub ready_quiet: bool,
    pub submit: Vec<String>,
    pub paste_gap_ms: Option<u64>,
    /// Opening instructions; the task follows after a blank line.
    pub body: String,
}

pub fn dir() -> PathBuf {
    crate::config::config_dir().join("templates")
}

/// Parses one template file. Err says what's wrong.
pub fn parse(name: &str, text: &str) -> Result<Template, String> {
    let text = text.replace("\r\n", "\n");
    let rest = text
        .strip_prefix("---\n")
        .ok_or("a template starts with a line `---`")?;
    let (header, body) = rest
        .split_once("\n---\n")
        .or_else(|| rest.strip_suffix("\n---").map(|h| (h, "")))
        .ok_or("the header needs a closing `---` line")?;
    let mut t = Template {
        name: name.to_string(),
        description: String::new(),
        command: String::new(),
        ready_quiet: false,
        submit: Vec::new(),
        paste_gap_ms: None,
        body: body.trim().to_string(),
    };
    for line in header.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "command" => t.command = v.to_string(),
            "description" => t.description = v.to_string(),
            "ready" => t.ready_quiet = v == "quiet",
            "submit" => t.submit = v.split_whitespace().map(String::from).collect(),
            "paste_gap_ms" => t.paste_gap_ms = v.parse().ok(),
            _ => {}
        }
    }
    if t.command.is_empty() {
        return Err("a template needs a `command:` line".into());
    }
    Ok(t)
}

pub fn load(name: &str) -> Option<Result<Template, String>> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let text = std::fs::read_to_string(dir().join(format!("{name}.md"))).ok()?;
    Some(parse(name, &text))
}

/// Every template, sorted by name (broken ones as errors).
pub fn list() -> Vec<(String, Result<Template, String>)> {
    let mut out: Vec<(String, Result<Template, String>)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_stem()?.to_string_lossy().into_owned();
            (path.extension()? == "md").then(|| {
                let parsed = std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| parse(&name, &t));
                (name, parsed)
            })
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The first message: instructions, a blank line, then the task.
pub fn first_message(t: &Template, task: &str) -> String {
    match (t.body.is_empty(), task.trim().is_empty()) {
        (true, _) => task.trim().to_string(),
        (false, true) => t.body.clone(),
        (false, false) => format!("{}\n\n{}", t.body, task.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_and_body() {
        let t = parse(
            "reviewer",
            "---\ndescription: Read-only review.\ncommand: claude --model x\nready: quiet\nsubmit: enter\npaste_gap_ms: 80\nname: ignored\n---\nYou review code.\nNo edits.\n",
        )
        .unwrap();
        assert_eq!(t.command, "claude --model x");
        assert_eq!(t.name, "reviewer");
        assert!(t.ready_quiet);
        assert_eq!(t.submit, ["enter"]);
        assert_eq!(t.paste_gap_ms, Some(80));
        assert_eq!(
            first_message(&t, "Check x.rs"),
            "You review code.\nNo edits.\n\nCheck x.rs"
        );
        assert!(parse("x", "no header").is_err());
        assert!(parse("x", "---\ndescription: d\n---\nbody").is_err());
    }
}
