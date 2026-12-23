//! The Ringmaster core (terminals that outlive windows) and how to reach it.
//! Like herdr-core: the core runs programs and keeps them alive; windows
//! and the CLI are its clients.

pub mod cli;
pub mod integration;
mod notes;
pub mod plugins;
pub mod proto;
pub mod server;
pub mod templates;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use proto::{ErrorBody, Op, Req};

/// `$RING_SOCKET`, else `~/Library/Caches/ringmaster/core.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RING_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster")
        .join("core.sock")
}

/// Creates the socket's folder, private to the user.
pub fn prepare_dir(socket: &Path) -> Result<(), String> {
    let dir = socket.parent().ok_or("socket path has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    Ok(())
}

fn whole(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or(path.into())
}

/// Starts `ring core` in the background (its own session, so it outlives
/// whoever started it), logging to `core.log` beside the socket.
fn start_core(socket: &Path) -> Result<(), String> {
    prepare_dir(socket)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log = socket.with_file_name("core.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let mut cmd = std::process::Command::new(exe);
    // Not in the project it happened to be started from: it would keep that
    // folder in use as long as it runs. Paths from there become whole ones.
    cmd.current_dir("/").env("RING_SOCKET", whole(socket));
    for key in ["RING_CONFIG_DIR", "RING_STATE_DIR"] {
        if let Some(dir) = std::env::var_os(key).filter(|d| !d.is_empty()) {
            cmd.env(key, whole(Path::new(&dir)));
        }
    }
    cmd.arg("core")
        .arg("serve")
        // Terminals started by the core shouldn't think they're nested.
        .env_remove("RING_TERMINAL_ID")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    let mut child = crate::procs::own_session(&mut cmd)
        .spawn()
        .map_err(|e| format!("starting the core: {e}"))?;
    // Reap it if it dies early, so it doesn't linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Connects to the core, starting it if it isn't running.
pub fn connect() -> Result<UnixStream, String> {
    let socket = socket_path();
    if let Ok(s) = UnixStream::connect(&socket) {
        return Ok(s);
    }
    start_core(&socket)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(&socket) {
            Ok(s) => return Ok(s),
            Err(e) if Instant::now() > deadline => {
                return Err(format!(
                    "the core didn't start ({e}); see {}",
                    socket.with_file_name("core.log").display()
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    }
}

/// Connects only if a core is already running.
pub fn connect_existing() -> Option<UnixStream> {
    UnixStream::connect(socket_path()).ok()
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Result<Value, ErrorBody>>>>>;

/// A connection to the core: calls from any thread; events go to a
/// callback on the connection's reader thread.
pub struct Client {
    writer: Mutex<UnixStream>,
    pending: Pending,
    next_id: Mutex<u64>,
}

impl Client {
    /// `on_event` gets every message without an id (data, exit, status...)
    /// and `None` when the connection closes.
    pub fn open(
        stream: UnixStream,
        mut on_event: impl FnMut(Option<Value>) + Send + 'static,
    ) -> Result<Client, String> {
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let replies = pending.clone();
        std::thread::Builder::new()
            .name("ring-core-client".into())
            .spawn(move || {
                for line in BufReader::new(reader).lines() {
                    let Ok(line) = line else { break };
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    match msg.get("id").and_then(Value::as_u64) {
                        Some(id) => {
                            // An older core answers a request it can't read
                            // with id 0: that's the oldest one still waiting.
                            let id = if id == 0 && msg.get("err").is_some() {
                                replies
                                    .lock()
                                    .ok()
                                    .and_then(|p| p.keys().min().copied())
                                    .unwrap_or(0)
                            } else {
                                id
                            };
                            let tx = replies.lock().ok().and_then(|mut p| p.remove(&id));
                            if let Some(tx) = tx {
                                let result = match msg.get("err") {
                                    Some(e) => Err(serde_json::from_value(e.clone()).unwrap_or(
                                        ErrorBody {
                                            kind: "error".into(),
                                            message: e.to_string(),
                                        },
                                    )),
                                    None => Ok(msg.get("ok").cloned().unwrap_or(Value::Null)),
                                };
                                let _ = tx.send(result);
                            }
                        }
                        None => on_event(Some(msg)),
                    }
                }
                // Fail whoever still waits for an answer.
                if let Ok(mut p) = replies.lock() {
                    p.clear();
                }
                on_event(None);
            })
            .map_err(|e| e.to_string())?;
        Ok(Client {
            writer: Mutex::new(stream),
            pending,
            next_id: Mutex::new(1),
        })
    }

    /// Sends a request; the answer comes through the returned channel.
    pub fn request(&self, op: Op) -> Receiver<Result<Value, ErrorBody>> {
        let (tx, rx) = mpsc::channel();
        let id = {
            let mut n = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, tx.clone());
        }
        let line = match serde_json::to_string(&Req { id, op }) {
            Ok(l) => l + "\n",
            Err(e) => {
                let _ = tx.send(Err(gone(&e.to_string())));
                return rx;
            }
        };
        let ok = self
            .writer
            .lock()
            .map(|mut w| w.write_all(line.as_bytes()).is_ok())
            .unwrap_or(false);
        if !ok {
            if let Ok(mut p) = self.pending.lock() {
                p.remove(&id);
            }
            let _ = tx.send(Err(gone("the core connection is closed")));
        }
        rx
    }

    /// Sends a request and waits for the answer.
    pub fn call(&self, op: Op) -> Result<Value, ErrorBody> {
        self.request(op)
            .recv()
            .unwrap_or_else(|_| Err(gone("the core closed the connection")))
    }

    /// Sends without waiting for the answer (input, resize).
    pub fn cast(&self, op: Op) {
        let rx = self.request(op);
        drop(rx);
    }
}

fn gone(message: &str) -> ErrorBody {
    ErrorBody {
        kind: "disconnected".into(),
        message: message.into(),
    }
}

/// `{"ev": "data", ...}` → (terminal, bytes).
/// Terminals left by an earlier window: started for a window, nobody
/// shows them now, not one of `ours`, and just a shell at its prompt
/// (no program in front, no agent status). Safe to offer to stop.
pub fn orphans<'a>(infos: &'a [proto::Info], ours: &[&str]) -> Vec<&'a proto::Info> {
    infos
        .iter()
        .filter(|i| {
            i.window
                && i.viewers == 0
                && i.state == "live"
                && i.foreground.is_none()
                && i.status.as_ref().is_none_or(|s| s.state == "idle")
                && !ours.contains(&i.id.as_str())
        })
        .collect()
}

/// Agents left by an earlier window (a window's terminal nobody shows,
/// with an agent in front or reporting a state). Agents live in spaces,
/// so the window opens them as tabs again.
pub fn leftover_agents<'a>(infos: &'a [proto::Info], ours: &[&str]) -> Vec<&'a proto::Info> {
    infos
        .iter()
        .filter(|i| {
            i.window
                && i.viewers == 0
                && i.state == "live"
                && !ours.contains(&i.id.as_str())
                && (i.foreground.as_deref().is_some_and(crate::agents::is_agent)
                    || i.status.as_ref().is_some_and(|s| s.state != "idle"))
        })
        .collect()
}

pub fn data_event(ev: &Value) -> Option<(&str, Vec<u8>)> {
    if ev.get("ev")?.as_str()? != "data" {
        return None;
    }
    let t = ev.get("t")?.as_str()?;
    let data = crate::engine::grid::base64_decode(ev.get("data")?.as_str()?)?;
    Some((t, data))
}

/// Pretty JSON for printing.
pub fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| json!(null).to_string())
}

#[cfg(test)]
mod orphan_tests {
    use super::*;
    use serde_json::json;

    fn info(
        id: &str,
        window: bool,
        viewers: usize,
        fg: Option<&str>,
        status: Option<&str>,
    ) -> proto::Info {
        serde_json::from_value(json!({
            "id": id, "command": "-zsh", "cwd": "/tmp", "pid": 1, "state": "live",
            "status": status.map(|s| json!({"state": s, "app": "claude", "msg": ""})),
            "foreground": fg, "cols": 80, "rows": 24, "created": 0,
            "window": window, "viewers": viewers,
        }))
        .unwrap()
    }

    #[test]
    fn only_idle_unshown_window_shells_are_orphans() {
        let infos = vec![
            info("t1", true, 0, None, None),            // orphan
            info("t2", true, 1, None, None),            // shown somewhere
            info("t3", false, 0, None, None),           // `ring run` background job
            info("t4", true, 0, Some("vim"), None),     // a program runs
            info("t5", true, 0, None, Some("working")), // an agent
            info("t6", true, 0, None, None),            // ours (just attached)
            info("t7", true, 0, None, Some("idle")),    // idle status: still a shell
        ];
        let ids: Vec<&str> = orphans(&infos, &["t6"])
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, ["t1", "t7"]);
    }

    #[test]
    fn leftover_agents_are_unshown_window_agents() {
        let infos = vec![
            info("t1", true, 0, None, None),            // a shell
            info("t2", true, 0, Some("claude"), None),  // agent in front
            info("t3", true, 1, Some("codex"), None),   // shown somewhere
            info("t4", false, 0, Some("claude"), None), // `ring run` job
            info("t5", true, 0, None, Some("working")), // reports a state
            info("t6", true, 0, Some("vim"), None),     // not an agent
            info("t7", true, 0, Some("codex"), None),   // ours
        ];
        let ids: Vec<&str> = leftover_agents(&infos, &["t7"])
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, ["t2", "t5"]);
    }
}
