//! What a tool call is called and about: its kind, the path or command it
//! works on, the change it makes. Agents name their tools differently;
//! the chat shows them the same way.

use serde_json::Value;

use super::model::{Diff, Item, Kind, Status, Tool, ToolKind};
use super::s;

/// A tool's kind by its name (any agent's spelling).
pub fn kind(name: &str) -> ToolKind {
    if name.starts_with("mcp__") {
        return ToolKind::Mcp;
    }
    let n = name.to_lowercase().replace(['_', '-', ' '], "");
    match n.as_str() {
        "read" | "readfile" | "view" | "cat" | "notebookread" | "readmanyfiles" | "viewfile" => {
            ToolKind::Read
        }
        "grep" | "search" | "glob" | "toolsearch" | "searchfilecontent" | "codebasesearch"
        | "grepsearch" | "find" => ToolKind::Search,
        "ls" | "list" | "listdirectory" | "listdir" | "listfiles" => ToolKind::List,
        "edit" | "write" | "multiedit" | "notebookedit" | "applypatch" | "patch" | "writefile"
        | "replace" | "strreplace" | "createfile" | "delete" | "move" => ToolKind::Edit,
        "bash" | "shell" | "execute" | "exec" | "runshellcommand" | "runcommand" | "terminal"
        | "powershell" | "monitor" => ToolKind::Run,
        "webfetch" | "websearch" | "fetch" | "googlewebsearch" => ToolKind::Web,
        "task" | "agent" | "subagent" | "skill" => ToolKind::Agent,
        "todowrite" | "updateplan" | "exitplanmode" | "enterplanmode" | "taskcreate"
        | "taskupdate" | "tasklist" | "taskget" => ToolKind::Plan,
        _ => ToolKind::Other,
    }
}

/// `path` as people read it: inside `cwd` relative, inside the home folder
/// with `~`.
pub fn short_path(path: &str, cwd: &str) -> String {
    let straight = straighten(path, cwd);
    let path = straight.as_str();
    if !cwd.is_empty()
        && let Some(rest) = path.strip_prefix(cwd)
        && (rest.is_empty() || rest.starts_with('/'))
    {
        let rest = rest.trim_start_matches('/');
        return if rest.is_empty() { "." } else { rest }.to_string();
    }
    if let Some(home) = dirs::home_dir()
        && let Some(rest) = path.strip_prefix(&*home.to_string_lossy())
        && rest.starts_with('/')
    {
        return format!("~{rest}");
    }
    path.to_string()
}

/// A path without `..`, where that needs no look at the disk: agents walk
/// up and down again to files that are right there.
fn straighten(path: &str, cwd: &str) -> String {
    if !path.split('/').any(|p| p == "..") {
        return path.to_string();
    }
    let whole = match path.starts_with('/') {
        true => path.to_string(),
        false if cwd.is_empty() => return path.to_string(),
        false => format!("{cwd}/{path}"),
    };
    let mut parts: Vec<&str> = Vec::new();
    for p in whole.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Calls that say nothing about the work: the agent looking up its own
/// tools.
pub fn quiet(t: &Tool) -> bool {
    t.name == "ToolSearch" && t.status != super::model::Status::Failed
}

/// Calls after which the agent goes on by itself some time: only as long as
/// its program runs.
pub fn plans_ahead(name: &str) -> bool {
    matches!(name, "ScheduleWakeup" | "CronCreate" | "Monitor")
}

/// Claude Code's own note of a plan, which the chat shows as the plan.
pub fn is_plan_file(path: &str) -> bool {
    path.contains("/.claude/plans/") || path.starts_with("~/.claude/plans/")
}

/// A command without what every call of the agent's shell adds: the
/// `/bin/zsh -lc '…'` around it, a leading `cd <the project> &&`.
pub fn tidy_command(cmd: &str, cwd: &str) -> String {
    let mut c = cmd.trim().to_string();
    for shell in ["/bin/zsh", "/bin/bash", "/bin/sh", "zsh", "bash", "sh"] {
        let Some(rest) = c
            .strip_prefix(shell)
            .and_then(|r| r.strip_prefix(" -lc ").or_else(|| r.strip_prefix(" -c ")))
        else {
            continue;
        };
        c = unquote(rest.trim());
        break;
    }
    if !cwd.is_empty()
        && let Some(rest) = c.strip_prefix("cd ")
        && let Some((dir, after)) = rest.split_once("&&")
        && unquote(dir.trim()).trim_end_matches('/') == cwd.trim_end_matches('/')
    {
        c = after.trim().to_string();
    }
    c
}

/// One shell word without its quotes ('it'"'"'s' → it's).
fn unquote(s: &str) -> String {
    if !s.starts_with(['\'', '"']) {
        return s.to_string();
    }
    let mut out = String::new();
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (Some('"') | None, '\\') => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    out
}

/// Fills in what a call works on from its arguments.
pub fn describe(t: &mut Tool, input: &Value, cwd: &str) {
    let first = |keys: &[&str]| -> String {
        keys.iter()
            .map(|k| s(input, k))
            .find(|v| !v.is_empty())
            .unwrap_or("")
            .to_string()
    };
    let path = first(&["file_path", "filePath", "notebook_path", "path", "filename"]);
    t.about = first(&["description"]);
    t.target = match t.kind {
        ToolKind::Run => tidy_command(&first(&["command", "cmd"]), cwd),
        ToolKind::Read | ToolKind::Edit | ToolKind::List => short_path(&path, cwd),
        ToolKind::Search => {
            let what = first(&["pattern", "query", "glob"]);
            match short_path(&path, cwd).as_str() {
                "" | "." => what,
                p => format!("{what} in {p}"),
            }
        }
        ToolKind::Web => first(&["url", "query"]),
        ToolKind::Agent => {
            let what = first(&["description", "skill", "name", "prompt"]);
            t.about = first(&["subagent_type", "agent"]);
            what
        }
        ToolKind::Plan => first(&["subject", "taskId"]),
        ToolKind::Mcp => {
            // mcp__server__tool
            let mut p = t.name.splitn(3, "__").skip(1);
            let (server, tool) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
            format!("{} · {}", server.replace('_', " "), tool.replace('_', " "))
        }
        ToolKind::Other => {
            let v = first(&[
                "command", "url", "query", "pattern", "title", "name", "message", "prompt", "text",
            ]);
            if v.is_empty() {
                short_path(&path, cwd)
            } else {
                v
            }
        }
    };
    if t.diffs.is_empty() && t.kind == ToolKind::Edit {
        t.diffs = planned_change(input, &t.target);
    }
}

/// The change an edit's arguments ask for (before it ran, or when the
/// agent doesn't report the result).
fn planned_change(input: &Value, path: &str) -> Vec<Diff> {
    let get = |a: &str, b: &str| input[a].as_str().or_else(|| input[b].as_str());
    if let Some(new) = input["content"].as_str() {
        return vec![line_diff(path, "", new)];
    }
    if let (Some(old), Some(new)) = (
        get("old_string", "oldString"),
        get("new_string", "newString"),
    ) {
        return vec![line_diff(path, old, new)];
    }
    let Some(edits) = input["edits"].as_array() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for e in edits {
        lines.extend(line_diff(path, s(e, "old_string"), s(e, "new_string")).lines);
    }
    vec![Diff::new(path, lines)]
}

/// Lines of context around a change.
const CONTEXT: usize = 3;
/// Above this many line pairs the middle is shown as removed + added
/// instead of being compared.
const MAX_CELLS: usize = 4_000_000;

/// A unified diff of two texts, by lines.
pub fn line_diff(path: &str, old: &str, new: &str) -> Diff {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let same_start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let same_end = a[same_start..]
        .iter()
        .rev()
        .zip(b[same_start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (
        &a[same_start..a.len() - same_end],
        &b[same_start..b.len() - same_end],
    );
    // (sign, text) of every line of both files.
    let mut all: Vec<(char, &str)> = a[..same_start].iter().map(|l| (' ', *l)).collect();
    if am.len() * bm.len() > MAX_CELLS {
        all.extend(am.iter().map(|l| ('-', *l)));
        all.extend(bm.iter().map(|l| ('+', *l)));
    } else {
        // Longest common subsequence, from the end.
        let w = bm.len() + 1;
        let mut len = vec![0u32; (am.len() + 1) * w];
        for i in (0..am.len()).rev() {
            for j in (0..bm.len()).rev() {
                len[i * w + j] = if am[i] == bm[j] {
                    len[(i + 1) * w + j + 1] + 1
                } else {
                    len[(i + 1) * w + j].max(len[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < am.len() || j < bm.len() {
            if i < am.len() && j < bm.len() && am[i] == bm[j] {
                all.push((' ', am[i]));
                i += 1;
                j += 1;
            } else if j >= bm.len() || (i < am.len() && len[(i + 1) * w + j] >= len[i * w + j + 1])
            {
                all.push(('-', am[i]));
                i += 1;
            } else {
                all.push(('+', bm[j]));
                j += 1;
            }
        }
    }
    all.extend(a[a.len() - same_end..].iter().map(|l| (' ', *l)));
    Diff::new(path, hunks(&all))
}

/// Only the changed parts, each under an `@@` line.
fn hunks(all: &[(char, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    let changed: Vec<usize> = (0..all.len()).filter(|i| all[*i].0 != ' ').collect();
    let mut at = 0;
    let (mut old_no, mut new_no, mut seen) = (1, 1, 0);
    while at < changed.len() {
        let from = changed[at].saturating_sub(CONTEXT);
        let mut to = changed[at];
        while at < changed.len() && changed[at] <= to + 2 * CONTEXT + 1 {
            to = changed[at];
            at += 1;
        }
        let to = (to + CONTEXT + 1).min(all.len());
        for (sign, _) in &all[seen..from] {
            old_no += usize::from(*sign != '+');
            new_no += usize::from(*sign != '-');
        }
        let count = |skip: char| all[from..to].iter().filter(|l| l.0 != skip).count();
        let (o, n) = (count('+'), count('-'));
        // An empty side is "0,0" as in git.
        let start = |no: usize, len: usize| if len == 0 { no - 1 } else { no };
        out.push(format!(
            "@@ -{},{o} +{},{n} @@",
            start(old_no, o),
            start(new_no, n)
        ));
        out.extend(all[from..to].iter().map(|(c, l)| format!("{c}{l}")));
        old_no += o;
        new_no += n;
        seen = to;
    }
    out
}

/// The words of a tool row: "Read", "Edited", "Running"...
pub fn verb(t: &Tool) -> &'static str {
    let live = t.status == Status::Running;
    match t.kind {
        ToolKind::Read if live => "Reading",
        ToolKind::Read => "Read",
        ToolKind::Search if live => "Searching",
        ToolKind::Search => "Searched",
        ToolKind::List if live => "Listing",
        ToolKind::List => "Listed",
        ToolKind::Edit if live => "Editing",
        ToolKind::Edit if t.diffs.len() == 1 && t.diffs[0].removed == 0 && creates(t) => "Created",
        ToolKind::Edit => "Edited",
        ToolKind::Run if live => "Running",
        ToolKind::Run => "Ran",
        ToolKind::Web if live => "Browsing",
        ToolKind::Web => "Browsed",
        ToolKind::Agent if live => "Agent working",
        ToolKind::Agent => "Agent",
        ToolKind::Plan => "Plan",
        ToolKind::Mcp if live => "Using",
        ToolKind::Mcp => "Used",
        ToolKind::Other => "",
    }
}

fn creates(t: &Tool) -> bool {
    t.name.to_lowercase().contains("write") || t.name.to_lowercase().contains("create")
}

/// The SF Symbol of a kind.
pub fn symbol(k: ToolKind) -> &'static str {
    match k {
        ToolKind::Read => "doc.text",
        ToolKind::Search => "magnifyingglass",
        ToolKind::List => "folder",
        ToolKind::Edit => "pencil",
        ToolKind::Run => "terminal",
        ToolKind::Web => "globe",
        ToolKind::Agent => "person.2",
        ToolKind::Plan => "checklist",
        ToolKind::Mcp => "puzzlepiece.extension",
        ToolKind::Other => "wrench.and.screwdriver",
    }
}

/// What a run of tool calls did, in a sentence: "Read 3 files, edited 1
/// file and ran 2 commands", kinds in the order they first came.
pub fn sentence(tools: &[&Tool], live: bool) -> String {
    let mut counts: Vec<(ToolKind, usize)> = Vec::new();
    for t in tools {
        match counts.iter_mut().find(|(k, _)| *k == t.kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((t.kind, 1)),
        }
    }
    let part = |(k, n): &(ToolKind, usize)| -> String {
        let many = |one: &str, more: &str| {
            if *n == 1 {
                format!("1 {one}")
            } else {
                format!("{n} {more}")
            }
        };
        let (now, then, what) = match k {
            ToolKind::Read => ("reading", "read", many("file", "files")),
            ToolKind::Search => ("searching", "searched", many("time", "times")),
            ToolKind::List => ("listing", "listed", many("folder", "folders")),
            ToolKind::Edit => ("editing", "edited", many("file", "files")),
            ToolKind::Run => ("running", "ran", many("command", "commands")),
            ToolKind::Web => ("browsing", "browsed", many("page", "pages")),
            ToolKind::Agent => ("running", "ran", many("agent", "agents")),
            ToolKind::Plan => ("updating", "updated", "the plan".to_string()),
            ToolKind::Mcp => ("using", "used", many("integration", "integrations")),
            ToolKind::Other => ("using", "used", many("tool", "tools")),
        };
        format!("{} {what}", if live { now } else { then })
    };
    let parts: Vec<String> = counts.iter().map(part).collect();
    let text = match parts.split_last() {
        None => return String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    let mut c = text.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Whether a call changed files.
pub fn changed(t: &Tool) -> bool {
    t.kind == ToolKind::Edit
        && t.status == Status::Done
        && t.diffs.iter().any(|d| !is_plan_file(&d.path))
}

/// One diff per file a turn changed.
pub fn merged(items: &[Item]) -> Vec<Diff> {
    let mut out: Vec<Diff> = Vec::new();
    for i in items {
        let Kind::Tool(t) = &i.kind else { continue };
        if !changed(t) {
            continue;
        }
        for d in t.diffs.iter().filter(|d| !is_plan_file(&d.path)) {
            match out.iter_mut().find(|o| o.path == d.path) {
                Some(o) => {
                    o.lines.extend(d.lines.iter().cloned());
                    o.added += d.added;
                    o.removed += d.removed;
                }
                None => out.push(d.clone()),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, input: Value) -> Tool {
        let mut t = Tool {
            name: name.into(),
            kind: kind(name),
            ..Tool::default()
        };
        describe(&mut t, &input, "/w/app");
        t
    }

    #[test]
    fn paths_without_detours() {
        assert_eq!(short_path("../../a/b/x.py", "/a/b"), "x.py");
        assert_eq!(short_path("/a/b/../c.py", "/a/b"), "/a/c.py");
        assert_eq!(short_path("../c.py", ""), "../c.py");
        assert!(is_plan_file("~/.claude/plans/x.md"));
    }

    #[test]
    fn calls_say_what_they_work_on() {
        let t = tool("Read", json!({"file_path": "/w/app/src/a.rs"}));
        assert_eq!((t.kind, t.target.as_str()), (ToolKind::Read, "src/a.rs"));
        let t = tool(
            "Bash",
            json!({"command": "cd /w/app && cargo test", "description": "Run the tests"}),
        );
        assert_eq!(t.target, "cargo test");
        assert_eq!(t.about, "Run the tests");
        let t = tool("Grep", json!({"pattern": "foo", "path": "/w/app/src"}));
        assert_eq!(t.target, "foo in src");
        let t = tool("mcp__claude_docs__batch_edit", json!({}));
        assert_eq!(
            (t.kind, t.target.as_str()),
            (ToolKind::Mcp, "claude docs · batch edit")
        );
        let t = tool("Read", json!({"file_path": "/w/apple/x"}));
        assert_eq!(t.target, "/w/apple/x", "another folder with the same start");
    }

    #[test]
    fn commands_lose_their_shell_wrapper() {
        let c = r#"/bin/zsh -lc "sed -i '' 's/\"'^two$/TWO/'\"' hello.txt""#;
        assert!(tidy_command(c, "").starts_with("sed -i '' "));
        assert_eq!(
            tidy_command("/bin/zsh -lc 'cat hello.txt'", ""),
            "cat hello.txt"
        );
        assert_eq!(tidy_command("bash -c ls", ""), "ls");
        assert_eq!(tidy_command("cd /other && ls", "/w"), "cd /other && ls");
    }

    #[test]
    fn diffs_show_only_the_changes() {
        let old: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        let new = old
            .replace("l5\n", "five\n")
            .replace("l25\n", "l25\nmore\n");
        let d = line_diff("a", &old, &new);
        assert_eq!((d.added, d.removed), (2, 1));
        assert_eq!(d.lines[0], "@@ -2,7 +2,7 @@");
        assert!(d.lines.contains(&"-l5".to_string()));
        assert!(d.lines.contains(&"+five".to_string()));
        let second = d.lines.iter().skip(1).find(|l| l.starts_with("@@"));
        assert_eq!(second.map(String::as_str), Some("@@ -23,6 +23,7 @@"));
        // A new file: everything is added.
        let d = line_diff("a", "", "x\ny\n");
        assert_eq!(d.lines, ["@@ -0,0 +1,2 @@", "+x", "+y"]);
        assert!(line_diff("a", "x", "x").lines.is_empty());
    }

    #[test]
    fn a_run_reads_as_a_sentence() {
        let read = tool("Read", json!({}));
        let edit = tool("Edit", json!({}));
        let run = tool("Bash", json!({}));
        assert_eq!(sentence(&[&read], false), "Read 1 file");
        assert_eq!(
            sentence(&[&read, &edit, &read, &run], false),
            "Read 2 files, edited 1 file and ran 1 command"
        );
        assert_eq!(sentence(&[&run, &run], true), "Running 2 commands");
        assert_eq!(sentence(&[], false), "");
    }
}
