//! Wire format between the core and its clients (windows, the CLI):
//! one JSON object per line over a Unix socket.
//!
//! Client → core: `{"id": 7, "op": "run", ...}`.
//! Core → client: `{"id": 7, "ok": ...}` or `{"id": 7, "err": {...}}`, and
//! events without an id: `{"ev": "data", "t": "t3", "data": "<base64>"}`.

use serde::{Deserialize, Serialize};

use crate::engine::shell::SpawnSpec;
use crate::engine::status::Report;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Req {
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

/// A terminal: `t3`, a name, or a number.
pub type Target = String;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Hello,
    /// Read config.toml again (a window reloaded its settings).
    Reload,
    Run(Run),
    Ls {
        #[serde(default)]
        all: bool,
    },
    Get {
        t: Target,
    },
    /// Text of the screen plus `lines` lines of history before it.
    Read {
        t: Target,
        #[serde(default)]
        lines: Option<usize>,
    },
    /// Types `text` (as a paste) and presses Enter.
    Send {
        t: Target,
        text: String,
        #[serde(default)]
        no_enter: bool,
        /// Send even if the terminal is blocked on the user.
        #[serde(default)]
        force: bool,
        /// Who is sending (`t7`), for the `<silk from=...>` tag.
        #[serde(default)]
        from: Option<String>,
    },
    /// Named keys: `enter`, `down`, `ctrl-c`, or literal text.
    Keys {
        t: Target,
        keys: Vec<String>,
    },
    /// Raw bytes typed by a viewer (base64).
    Input {
        t: Target,
        data: String,
    },
    Resize {
        t: Target,
        cols: u16,
        rows: u16,
        #[serde(default)]
        cell_w: u16,
        #[serde(default)]
        cell_h: u16,
    },
    /// Start streaming a terminal to this connection: the reply carries a
    /// snapshot, then `data` events follow.
    Attach {
        t: Target,
        cols: u16,
        rows: u16,
        #[serde(default)]
        display: Option<Display>,
    },
    Detach {
        t: Target,
    },
    /// Stop the current turn (Ctrl+C to the foreground job).
    Interrupt {
        t: Target,
    },
    Kill {
        t: Target,
    },
    /// Forget a finished terminal (kills it first if it still runs).
    Rm {
        t: Target,
    },
    /// Wait until a terminal stops working or exits, prints `output`, or
    /// (with `children`) until the caller's children are done.
    Wait {
        #[serde(default)]
        t: Option<Target>,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        children: Option<String>,
        #[serde(default)]
        from: Option<String>,
        #[serde(default)]
        timeout: Option<f64>,
    },
    Label {
        t: Target,
        key: String,
        #[serde(default)]
        value: Option<String>,
    },
    /// Sets a terminal's status like OSC 7501 would (for agent hooks).
    Status {
        t: Target,
        report: crate::engine::status::Report,
    },
    Rename {
        t: Target,
        name: String,
    },
    /// Subscribe to lifecycle events (created, exited, status, title...).
    Events,
    /// A Silk window app says it takes `do` commands (and gets events).
    WindowApp,
    /// Run a window action (Action syntax, e.g. `new_tab`, `open_space:x`)
    /// in the window showing terminal `t`, else the frontmost one.
    Do {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        t: Option<Target>,
    },
    /// Shut the core down (ends every terminal).
    Stop,
}

/// Colors and cell size a viewer uses, so the core can answer a program's
/// color queries (OSC 10/11/12) the way the window shows it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Display {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    #[serde(default)]
    pub cell_w: u16,
    #[serde(default)]
    pub cell_h: u16,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Run {
    /// Exact program to start (a window's shell). Otherwise `argv` or
    /// `command` runs through the login shell, or the shell itself.
    #[serde(default)]
    pub spec: Option<SpawnSpec>,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    /// The terminal that started it (`$SILK_TERMINAL_ID`).
    #[serde(default)]
    pub parent: Option<String>,
    /// Keep running after the parent ends.
    #[serde(default)]
    pub outlive_parent: bool,
    /// Remove the record once it exits and someone got the exit code.
    #[serde(default)]
    pub rm: bool,
    /// Tell the parent when it exits.
    #[serde(default = "yes")]
    pub notify: bool,
    /// Started for a window (not by the CLI/an agent).
    #[serde(default)]
    pub window: bool,
    /// First message for an agent (a template's instructions + task),
    /// sent once it's ready.
    #[serde(default)]
    pub task: Option<String>,
    /// Ready = output went quiet (default: its first status report).
    #[serde(default)]
    pub ready_quiet: bool,
    /// Keys that submit a message (default Enter).
    #[serde(default)]
    pub submit: Vec<String>,
    #[serde(default)]
    pub paste_gap_ms: Option<u64>,
    /// Scrollback to show before the program's output (VT bytes, base64):
    /// a restored window pane whose terminal was gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<String>,
}

fn yes() -> bool {
    true
}

/// What `ls`/`get` show about a terminal.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Info {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub command: String,
    /// Launch folder.
    pub cwd: String,
    /// Current folder (shell report or the process's).
    #[serde(default, rename = "where")]
    pub where_: Option<String>,
    pub pid: i32,
    /// `live` or `finished`.
    pub state: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub status: Option<Report>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub labels: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub title: String,
    /// The program in front, if not the shell itself.
    #[serde(default)]
    pub foreground: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// Seconds since the Unix epoch.
    pub created: u64,
    /// Started for a window.
    #[serde(default)]
    pub window: bool,
    /// Windows currently showing it.
    #[serde(default)]
    pub viewers: usize,
    /// `{sent, reason}` for a template launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_message: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ErrorBody {
    /// not_found, needs_target, blocked, finished, bad_request, spawn_failed...
    pub kind: String,
    pub message: String,
}

/// Process exit codes for CLI errors (as hc uses them).
pub fn exit_code(kind: &str) -> i32 {
    match kind {
        "not_found" => 3,
        "needs_target" => 7,
        "blocked" => 9,
        "finished" => 11,
        _ => 1,
    }
}

/// Standard base64 with padding.
pub fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"\x00\xff\x10hello"] {
            assert_eq!(
                crate::engine::grid::base64_decode(&b64(data)).unwrap(),
                data
            );
        }
        assert_eq!(b64(b"Apply?"), "QXBwbHk/");
    }

    #[test]
    fn requests_are_flat_json() {
        let r: Req = serde_json::from_str(r#"{"id":3,"op":"read","t":"t1","lines":5}"#).unwrap();
        assert!(matches!(r.op, Op::Read { ref t, lines: Some(5) } if t == "t1"));
        let r: Req = serde_json::from_str(r#"{"id":4,"op":"run","argv":["ls"]}"#).unwrap();
        assert!(matches!(r.op, Op::Run(ref run) if run.argv == ["ls"] && run.notify));
        let back = serde_json::to_string(&r).unwrap();
        assert!(back.contains(r#""op":"run""#), "{back}");
    }
}
