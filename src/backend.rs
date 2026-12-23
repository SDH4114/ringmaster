//! What a pane talks to: a shell Ringmaster started itself (local PTY), or a
//! terminal that lives in the Ringmaster core and survives the window.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::daemon::Client;
use crate::daemon::proto::{self, Op};
use crate::engine::layout::PaneId;
use crate::engine::pty::{self, Pty};

/// Core terminal ids (`t3`) → panes showing them, filled before a pane
/// attaches so its output finds it.
pub type CoreRoutes = Arc<Mutex<HashMap<String, PaneId>>>;

pub struct CoreTerm {
    pub id: String,
    pub client: Arc<Client>,
    pub pid: i32,
    /// Set when the window goes away without ending the terminal (quit,
    /// detach); otherwise dropping the pane ends it.
    pub keep: Cell<bool>,
    pub routes: CoreRoutes,
}

pub enum Backend {
    Local(Pty),
    Core(CoreTerm),
}

impl Backend {
    pub fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        match self {
            Backend::Local(p) => p.write(bytes),
            Backend::Core(c) => c.client.cast(Op::Input {
                t: c.id.clone(),
                data: proto::b64(bytes),
                from: None,
            }),
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) {
        match self {
            Backend::Local(p) => p.resize(cols, rows, cell_w, cell_h),
            Backend::Core(c) => c.client.cast(Op::Resize {
                t: c.id.clone(),
                cols,
                rows,
                cell_w,
                cell_h,
            }),
        }
    }

    pub fn pid(&self) -> i32 {
        match self {
            Backend::Local(p) => p.pid(),
            Backend::Core(c) => c.pid,
        }
    }

    /// The shell's folder (the core runs on this machine, so the pid is
    /// local).
    pub fn cwd(&self) -> Option<PathBuf> {
        match self {
            Backend::Local(p) => p.cwd(),
            Backend::Core(c) => pty::cwd_of(c.pid),
        }
    }

    /// The program in front, if it isn't the shell.
    pub fn running_program(&self) -> Option<String> {
        match self {
            Backend::Local(p) => p.running_program(),
            Backend::Core(c) => c
                .client
                .call(Op::Get { t: c.id.clone() })
                .ok()
                .and_then(|v| v["foreground"].as_str().map(String::from)),
        }
    }

    /// The core answers terminal queries itself; a window must not answer
    /// them a second time.
    pub fn answers_queries(&self) -> bool {
        matches!(self, Backend::Local(_))
    }

    pub fn core_id(&self) -> Option<&str> {
        match self {
            Backend::Core(c) => Some(&c.id),
            Backend::Local(_) => None,
        }
    }

    /// Leave the terminal running when this pane goes away.
    pub fn keep(&self) {
        if let Backend::Core(c) = self {
            c.keep.set(true);
        }
    }
}

impl Drop for CoreTerm {
    fn drop(&mut self) {
        if let Ok(mut r) = self.routes.lock() {
            r.remove(&self.id);
        }
        // A crash drops every pane too, and the agents in them must go on:
        // the next launch finds them in the core.
        if !self.keep.get() && !std::thread::panicking() {
            // Closing a pane ends its terminal (like closing a shell).
            self.client.cast(Op::Rm {
                t: self.id.clone(),
                from: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixStream;

    /// A pane of the terminal `t1`, and the core's end of its connection.
    fn pane() -> (CoreTerm, UnixStream) {
        let (window, core) = UnixStream::pair().unwrap();
        core.set_nonblocking(true).unwrap();
        let term = CoreTerm {
            id: "t1".into(),
            client: Arc::new(Client::open(window, |_| {}).unwrap()),
            pid: 0,
            keep: Cell::new(false),
            routes: CoreRoutes::default(),
        };
        (term, core)
    }

    /// What the core was told so far.
    fn told(core: &mut UnixStream) -> String {
        let mut buf = [0; 4096];
        let n = core.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[test]
    fn closing_a_pane_ends_its_terminal() {
        let (term, mut core) = pane();
        drop(term);
        assert!(told(&mut core).contains("\"rm\""));
        let (term, mut core) = pane();
        term.keep.set(true);
        drop(term);
        assert_eq!(told(&mut core), "");
    }

    #[test]
    fn a_crash_of_the_window_leaves_the_terminals_running() {
        let (term, mut core) = pane();
        let crash = std::thread::spawn(move || {
            let _term = term;
            panic!("a crash this test asks for");
        });
        assert!(crash.join().is_err());
        assert_eq!(told(&mut core), "");
    }
}
