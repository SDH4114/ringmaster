//! Shell process inside a pseudo-terminal (PTY), using plain libc calls.

use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use super::shell::SpawnSpec;

pub struct Pty {
    master: File,
    child: libc::pid_t,
    /// The child was waited for: its pid may belong to someone else now.
    reaped: Arc<AtomicBool>,
}

fn winsize(cols: u16, rows: u16, cell_w: u16, cell_h: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: cols.saturating_mul(cell_w),
        ws_ypixel: rows.saturating_mul(cell_h),
    }
}

impl Pty {
    /// Starts `spec` in a new PTY of the given size.
    pub fn spawn(spec: &SpawnSpec, cols: u16, rows: u16) -> io::Result<Pty> {
        // Build every C string BEFORE fork: the child may only call
        // async-signal-safe functions, so no allocations after fork.
        let program = CString::new(spec.program.as_os_str().as_bytes())?;
        let argv_c = spec
            .argv
            .iter()
            .map(|a| CString::new(a.as_str()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut argv: Vec<*const libc::c_char> = argv_c.iter().map(|a| a.as_ptr()).collect();
        argv.push(std::ptr::null());

        let overridden = |key: &OsStr| spec.env.iter().any(|(k, _)| OsStr::new(k) == key);
        let mut env_c = Vec::new();
        for (key, value) in std::env::vars_os().filter(|(k, _)| !overridden(k)) {
            let mut kv = key.into_vec();
            kv.push(b'=');
            kv.extend_from_slice(value.as_bytes());
            if let Ok(c) = CString::new(kv) {
                env_c.push(c);
            }
        }
        for (key, value) in &spec.env {
            env_c.push(CString::new(format!("{key}={value}"))?);
        }
        let mut envp: Vec<*const libc::c_char> = env_c.iter().map(|e| e.as_ptr()).collect();
        envp.push(std::ptr::null());
        let cwd = CString::new(spec.cwd.as_os_str().as_bytes())?;

        // macOS takes `*mut winsize`, Linux `*const`: a raw pointer fits both.
        let mut ws = winsize(cols, rows, 0, 0);
        let ws_ptr: *mut libc::winsize = &mut ws;
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                ws_ptr as _,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        // Close-on-exec right away, so shells of other panes never inherit
        // this PTY (dup2 below clears the flag on the child's 0/1/2).
        unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
        }

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            return Err(err);
        }

        if pid == 0 {
            // Child: become session leader, take the PTY as controlling
            // terminal, wire stdio to it and exec the shell.
            unsafe {
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave, 0);
                libc::dup2(slave, 1);
                libc::dup2(slave, 2);
                libc::chdir(cwd.as_ptr());
                libc::execve(program.as_ptr(), argv.as_ptr(), envp.as_ptr());
                libc::_exit(127);
            }
        }

        // Parent.
        unsafe {
            libc::close(slave);
        }
        let master = unsafe { File::from_raw_fd(master) };
        Ok(Pty {
            master,
            child: pid,
            reaped: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The shell's current folder (macOS `proc_pidinfo`), for new splits.
    pub fn cwd(&self) -> Option<PathBuf> {
        cwd_of(self.child)
    }

    pub fn pid(&self) -> libc::pid_t {
        self.child
    }

    /// A function that waits for the child to end and returns its exit
    /// code (128 + signal for a signal), for a thread to call once the
    /// PTY closed.
    pub fn waiter(&self) -> impl FnOnce() -> i32 + Send + 'static {
        let (pid, reaped) = (self.child, self.reaped.clone());
        move || {
            let mut status = 0;
            let rc = loop {
                // SAFETY: waiting for our own child.
                let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
                if rc == -1 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break rc;
            };
            reaped.store(true, Ordering::SeqCst);
            if rc != pid {
                return -1;
            }
            if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                -1
            }
        }
    }

    /// Another handle for writing (from a thread).
    pub fn writer(&self) -> File {
        self.master.try_clone().expect("dup pty fd")
    }

    /// Set once the child was waited for.
    pub fn reaped_flag(&self) -> Arc<AtomicBool> {
        self.reaped.clone()
    }

    /// Sends a signal to the child's process group (the whole job).
    pub fn signal(&self, sig: libc::c_int) {
        if !self.reaped.load(Ordering::SeqCst) {
            // SAFETY: plain signal to a child we haven't reaped.
            unsafe {
                libc::kill(-self.child, sig);
                libc::kill(self.child, sig);
            }
        }
    }

    /// Name of the program in the foreground if it isn't the shell itself
    /// (vim, a build, ssh...), for "close anyway?" questions.
    pub fn running_program(&self) -> Option<String> {
        // SAFETY: plain syscalls on our own fd / a pid.
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if fg <= 0 || fg == self.child {
            return None;
        }
        let name = name_of(fg);
        Some(if name.is_empty() {
            "a program".into()
        } else {
            name
        })
    }

    /// Spawns a thread that reads shell output and hands every chunk to
    /// `on_data`. `on_exit` runs once when the shell is gone.
    pub fn spawn_reader<F, E>(&self, mut on_data: F, on_exit: E) -> io::Result<()>
    where
        F: FnMut(Vec<u8>) + Send + 'static,
        E: FnOnce() + Send + 'static,
    {
        let mut reader = self.master.try_clone()?;
        thread::Builder::new()
            .name("ring-pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            trace("<<", &buf[..n]);
                            on_data(buf[..n].to_vec())
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        // EIO here means the shell closed the PTY.
                        Err(_) => break,
                    }
                }
                on_exit();
            })?;
        Ok(())
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        trace(">>", bytes);
        if let Err(e) = self.master.write_all(bytes) {
            eprintln!("ring: write to pty failed: {e}");
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) {
        let ws = winsize(cols, rows, cell_w, cell_h);
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws);
        }
    }
}

/// Short name of process `pid` ("vim", "cargo"), "" if unknown.
#[cfg(target_os = "macos")]
pub fn name_of(pid: libc::pid_t) -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer and its length.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    String::from_utf8_lossy(&buf[..n.max(0) as usize]).into_owned()
}

/// Short name of process `pid` (`/proc/<pid>/comm`), "" if unknown.
#[cfg(not(target_os = "macos"))]
pub fn name_of(pid: libc::pid_t) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|s| s.trim_end().to_string())
        .unwrap_or_default()
}

/// Current folder of process `pid` (the `/proc/<pid>/cwd` link).
#[cfg(not(target_os = "macos"))]
pub fn cwd_of(pid: libc::pid_t) -> Option<PathBuf> {
    let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    path.is_dir().then_some(path)
}

/// Current folder of process `pid` (macOS proc_pidinfo).
#[cfg(target_os = "macos")]
pub fn cwd_of(pid: libc::pid_t) -> Option<PathBuf> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if n != size {
        return None;
    }
    let raw = info.pvi_cdir.vip_path.as_flattened();
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    let path = PathBuf::from(OsStr::from_bytes(&bytes));
    path.is_dir().then_some(path)
}

/// Debug aid: with `RING_TRACE=/path/file` every byte to (`>>`) and from
/// (`<<`) the shell is appended to that file, escaped.
fn trace(dir: &str, bytes: &[u8]) {
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var("RING_TRACE").ok()) else {
        return;
    };
    let line = format!("{dir} {}\n", bytes.escape_ascii());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        unsafe {
            libc::kill(self.child, libc::SIGHUP);
            let mut status = 0;
            libc::waitpid(self.child, &mut status, libc::WNOHANG);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::grid::Term;
    use crate::engine::parser::Parser;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Real shell in a real PTY, output fed through the parser into a grid.
    #[test]
    fn shell_round_trip() {
        let spec = SpawnSpec {
            program: "/bin/sh".into(),
            argv: vec!["sh".into()],
            cwd: "/tmp".into(),
            env: vec![("RING_TEST_VAR".into(), "from_spec".into())],
        };
        let mut pty = Pty::spawn(&spec, 40, 5).expect("spawn");
        let (tx, rx) = mpsc::channel();
        let done = tx.clone();
        pty.spawn_reader(
            move |bytes| {
                let _ = tx.send(Some(bytes));
            },
            move || {
                let _ = done.send(None);
            },
        )
        .expect("reader");
        let mut term = Term::new(40, 5, 100);
        let mut parser = Parser::new();
        // The first output (the prompt) means the shell is running in its
        // folder; asking earlier races with the child's chdir.
        let first = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("prompt")
            .expect("output");
        parser.advance(&mut term, &first);
        let cwd = pty.cwd().expect("cwd");
        assert!(cwd.ends_with("tmp"), "{cwd:?}");
        pty.write(b"printf 'ring_%s\\n' ok; tput cols; echo $RING_TEST_VAR; exit\n");

        while let Ok(Some(bytes)) = rx.recv_timeout(Duration::from_secs(5)) {
            parser.advance(&mut term, &bytes);
        }
        let lines = term.lines_text();
        assert!(lines.iter().any(|l| l == "ring_ok"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "40"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "from_spec"), "{lines:?}");
    }

    /// The shell at its prompt is not "a running program"; `sleep` started
    /// from it is.
    #[test]
    fn detects_foreground_program() {
        let spec = SpawnSpec {
            program: "/bin/zsh".into(),
            argv: vec!["zsh".into(), "-f".into(), "-i".into()],
            cwd: "/tmp".into(),
            env: vec![],
        };
        let mut pty = Pty::spawn(&spec, 40, 5).expect("spawn");
        let (tx, rx) = mpsc::channel();
        pty.spawn_reader(
            move |bytes| {
                let _ = tx.send(bytes);
            },
            || {},
        )
        .expect("reader");
        rx.recv_timeout(Duration::from_secs(5)).expect("prompt");
        assert_eq!(pty.running_program(), None);
        assert_eq!(crate::procs::in_front(pty.pid()), Some(pty.pid()));
        pty.write(b"sleep 5\n");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut found = None;
        while found.is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            found = pty.running_program();
        }
        assert_eq!(found.as_deref(), Some("sleep"));
        let front = crate::procs::in_front(pty.pid()).unwrap();
        assert_eq!(crate::procs::args(front), ["sleep", "5"]);
    }
}
