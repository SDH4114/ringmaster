//! What a program in a pane asks of the window around it.

use super::agents::core;
use crate::daemon::proto::{Op, Run};
use std::path::Path;

/// The terminal this runs in.
pub fn caller() -> Option<String> {
    std::env::var("RING_TERMINAL_ID").ok()
}

/// Runs an action of the window's, like `ring do`.
pub fn act(action: String) -> Result<(), String> {
    core()?
        .call(Op::Do {
            action,
            t: caller(),
        })
        .map(drop)
        .map_err(|e| e.message)
}

/// Opens a file of a repository in the editor, in the next tab.
pub fn open_file(root: &Path, file: &str, line: u32) -> Result<(), String> {
    let path = root.join(file);
    act(format!("edit_file:{}:{line}:1", path.display()))
}

/// Runs a program in a new tab; its terminal, and whether a window shows
/// it (it runs in the background without one).
pub fn run_in_tab(
    argv: Vec<String>,
    name: &str,
    root: &Path,
    task: Option<String>,
) -> Result<(String, bool), String> {
    let c = core()?;
    let v = c
        .call(Op::Run(Run {
            argv,
            cwd: Some(root.to_string_lossy().into_owned()),
            name: Some(name.to_string()),
            window: true,
            notify: false,
            ready_quiet: task.is_some(),
            answer_now: true,
            task,
            ..Run::default()
        }))
        .map_err(|e| e.message)?;
    let id = v["id"].as_str().unwrap_or_default().to_string();
    let shown = c.call(Op::Do {
        action: format!("open_terminal:{id}"),
        t: caller(),
    });
    Ok((id, shown.is_ok()))
}

/// The same for a person: they go there.
pub fn show_in_tab(argv: Vec<String>, name: &str, root: &Path) -> Result<(), String> {
    let (t, shown) = run_in_tab(argv, name, root, None)?;
    match shown {
        true => act(format!("goto_terminal:{t}")),
        false => Ok(()),
    }
}

/// This program with other arguments.
pub fn ring(args: &[&str]) -> Result<Vec<String>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy().into_owned();
    Ok(std::iter::once(exe)
        .chain(args.iter().map(|a| a.to_string()))
        .collect())
}
