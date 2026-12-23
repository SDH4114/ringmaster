//! Programs that run on this computer: who started them, which of them
//! work in a folder, what they use and the ports they listen on.

use crate::engine::pty::{cwd_of, name_of};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Lets `cmd` start in a session of its own, away from our terminal: an
/// interactive shell takes the terminal it finds from the program that runs
/// there (`ring review` asking which agents are installed).
pub fn own_session(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    }
}

/// Every process this user may ask about.
#[cfg(target_os = "macos")]
pub fn all() -> Vec<libc::pid_t> {
    // SAFETY: without a buffer it only counts; then the buffer and its size.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Some may start in between.
    let mut pids = vec![0 as libc::pid_t; n.max(0) as usize + 64];
    let bytes = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(n.max(0) as usize);
    pids.retain(|p| *p > 0);
    pids
}

#[cfg(not(target_os = "macos"))]
pub fn all() -> Vec<libc::pid_t> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

/// The programs whose current folder is `dir`, in it, or above it up to
/// `top`. Both without links in them, as the system names them.
pub fn inside(dir: &Path, top: &Path) -> Vec<(libc::pid_t, String)> {
    let there = |c: &Path| c.starts_with(dir) || dir.starts_with(c) && c.starts_with(top);
    all()
        .into_iter()
        .filter(|p| cwd_of(*p).is_some_and(|c| there(&c)))
        .map(|p| (p, name_of(p)))
        .collect()
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: libc::pid_t) -> Option<libc::proc_bsdinfo> {
    // SAFETY: a plain struct of numbers, filled in up to its size.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let into = (&raw mut info).cast();
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, into, size) };
    (n == size).then_some(info)
}

/// The program in front in the terminal where `pid` runs: what a person
/// started last there, else the shell itself.
#[cfg(target_os = "macos")]
pub fn in_front(pid: libc::pid_t) -> Option<libc::pid_t> {
    let front = bsd_info(pid)?.e_tpgid as libc::pid_t;
    (front > 0).then_some(front)
}

#[cfg(not(target_os = "macos"))]
pub fn in_front(pid: libc::pid_t) -> Option<libc::pid_t> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name: state, parent, group, session, device, front group.
    let front = stat.rsplit_once(')')?.1.split_whitespace().nth(5)?;
    front.parse().ok().filter(|p| *p > 0)
}

/// The process that started it.
#[cfg(target_os = "macos")]
fn parent(pid: libc::pid_t) -> Option<libc::pid_t> {
    bsd_info(pid).map(|i| i.pbi_ppid as libc::pid_t)
}

#[cfg(not(target_os = "macos"))]
fn parent(pid: libc::pid_t) -> Option<libc::pid_t> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name comes first, and may hold spaces and brackets itself.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Every program's parent and terminal device (0: none).
pub type Kin = HashMap<libc::pid_t, (libc::pid_t, u32)>;

#[cfg(target_os = "macos")]
pub fn kin() -> Kin {
    let one = |pid| {
        let i = bsd_info(pid)?;
        Some((pid, (i.pbi_ppid as libc::pid_t, device(i.e_tdev))))
    };
    all().into_iter().filter_map(one).collect()
}

#[cfg(not(target_os = "macos"))]
pub fn kin() -> Kin {
    let one = |pid| read(pid).map(|p| (pid, (p.parent, p.tty)));
    all().into_iter().filter_map(one).collect()
}

/// NODEV is all ones.
#[cfg(target_os = "macos")]
fn device(n: u32) -> u32 {
    if n == u32::MAX { 0 } else { n }
}

/// Programs that were started first, and what they stand for.
#[derive(Clone, Debug, Default)]
pub struct Roots {
    by_pid: HashMap<libc::pid_t, usize>,
    by_device: HashMap<u32, usize>,
}

impl Roots {
    /// `terminal`: whoever has its device is its too. A program whose
    /// shell has ended still has it.
    pub fn add(&mut self, pid: libc::pid_t, what: usize, terminal: bool, kin: &Kin) {
        self.by_pid.insert(pid, what);
        if let Some((_, tty)) = kin.get(&pid).filter(|k| terminal && k.1 != 0) {
            self.by_device.insert(*tty, what);
        }
    }

    /// Which one started this program, however far up.
    pub fn of(&self, pid: libc::pid_t, kin: &Kin) -> Option<usize> {
        let up = |p: &libc::pid_t| kin.get(p).map(|k| k.0);
        let mut line = std::iter::successors(Some(pid), up).take(100);
        line.find_map(|p| self.by_pid.get(&p))
            .or_else(|| self.by_device.get(&kin.get(&pid)?.1))
            .copied()
    }
}

/// Whether it is one of `roots`, or was started by one, however far down.
pub fn under(pid: libc::pid_t, roots: &[libc::pid_t]) -> bool {
    std::iter::successors(Some(pid), |p| parent(*p).filter(|p| *p > 1))
        .take(100)
        .any(|p| roots.contains(&p))
}

// ── What they use ───────────────────────────────────────────────────────

/// A program as it was a moment ago.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proc {
    pub pid: libc::pid_t,
    pub parent: libc::pid_t,
    /// The terminal device it belongs to; 0: none.
    pub tty: u32,
    /// With its number this names it for good: numbers are used again.
    pub started: u64,
    pub name: String,
    /// Processor time since it started.
    pub spent: Duration,
    /// Bytes of its own: macOS as in Activity Monitor, Linux without what
    /// it shares.
    pub memory: u64,
}

/// None: it ended, or belongs to somebody else.
#[cfg(target_os = "macos")]
pub fn read(pid: libc::pid_t) -> Option<Proc> {
    let info = bsd_info(pid)?;
    // SAFETY: a plain struct of numbers, of the kind the call is told.
    let mut used: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let into = (&raw mut used).cast();
    if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, into) } != 0 {
        return None;
    }
    // The clock's own unit: nanoseconds on Intel, 125/3 of one on Apple's.
    unsafe extern "C" {
        fn mach_timebase_info(unit: *mut [u32; 2]) -> libc::c_int;
    }
    static UNIT: std::sync::OnceLock<[u32; 2]> = std::sync::OnceLock::new();
    let [n, d] = *UNIT.get_or_init(|| {
        let mut unit = [0; 2];
        // SAFETY: fills in two numbers.
        unsafe { mach_timebase_info(&mut unit) };
        unit.map(|n| n.max(1))
    });
    let ticks = u128::from(used.ri_user_time) + u128::from(used.ri_system_time);
    Some(Proc {
        pid,
        parent: info.pbi_ppid as libc::pid_t,
        tty: device(info.e_tdev),
        started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        name: name_of(pid),
        spent: Duration::from_nanos((ticks * u128::from(n) / u128::from(d)) as u64),
        memory: used.ri_phys_footprint,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn read(pid: libc::pid_t) -> Option<Proc> {
    let file = |name: &str| std::fs::read_to_string(format!("/proc/{pid}/{name}")).ok();
    // SAFETY: reads two constants of the system.
    let (tick, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let units = (tick.max(1) as u64, page.max(1) as u64);
    from_proc(pid, &file("stat")?, &file("statm")?, units)
}

/// From Linux's `/proc/N/stat` and `statm`; `units` = clock ticks in a
/// second and bytes in a page.
#[cfg(any(test, not(target_os = "macos")))]
fn from_proc(pid: libc::pid_t, stat: &str, statm: &str, units: (u64, u64)) -> Option<Proc> {
    // The name comes first, and may hold spaces and brackets itself.
    let (name, rest) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // Numbered from 1 in proc(5); the third is the first one here.
    let n = |i: usize| fields.get(i - 3)?.parse::<i64>().ok();
    if matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    let pages: Vec<u64> = statm
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    let ticks = (n(14)? + n(15)?).max(0) as u64;
    Some(Proc {
        pid,
        parent: n(4)? as libc::pid_t,
        tty: n(7)? as u32,
        started: n(22)? as u64,
        name: name.split_once('(')?.1.to_string(),
        spent: Duration::from_millis(ticks * 1000 / units.0),
        memory: pages.get(1)?.saturating_sub(*pages.get(2)?) * units.1,
    })
}

/// Reads all programs again and again: what each takes of the processor
/// shows between two readings.
#[derive(Default)]
pub struct Meter {
    before: HashMap<(libc::pid_t, u64), Duration>,
    at: Option<Instant>,
}

impl Meter {
    /// Every program, and percent of one core; None the first time.
    pub fn read(&mut self) -> Vec<(Proc, Option<f32>)> {
        let list = all().into_iter().filter_map(read).collect();
        self.compare(list, Instant::now())
    }

    fn compare(&mut self, list: Vec<Proc>, now: Instant) -> Vec<(Proc, Option<f32>)> {
        let since = self.at.map(|at| now.duration_since(at).as_secs_f32());
        let since = since.filter(|s| *s > 0.0);
        let before = std::mem::take(&mut self.before);
        self.at = Some(now);
        self.before = list.iter().map(|p| ((p.pid, p.started), p.spent)).collect();
        list.into_iter()
            .map(|p| {
                let old = before.get(&(p.pid, p.started)).copied();
                let new = p.spent.saturating_sub(old.unwrap_or_default());
                let load = since.map(|s| new.as_secs_f32() / s * 100.0);
                (p, load)
            })
            .collect()
    }
}

/// What it was started with; the first word is the program.
#[cfg(target_os = "macos")]
pub fn args(pid: libc::pid_t) -> Vec<String> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size = 0;
    // SAFETY: without a buffer it says how much it needs, then fills in at
    // most that much.
    let mut ask = |into: *mut libc::c_void, size: &mut usize| unsafe {
        libc::sysctl(name.as_mut_ptr(), 3, into, size, std::ptr::null_mut(), 0) == 0
    };
    if !ask(std::ptr::null_mut(), &mut size) {
        return Vec::new();
    }
    let mut buf = vec![0u8; size];
    if !ask(buf.as_mut_ptr().cast(), &mut size) {
        return Vec::new();
    }
    buf.truncate(size);
    let Some((count, rest)) = buf.split_first_chunk::<4>() else {
        return Vec::new();
    };
    // The program's path, zeros, then the words. The environment comes
    // after them: never further than their number.
    let path = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
    let rest = &rest[path..];
    let words = rest.iter().position(|b| *b != 0).unwrap_or(rest.len());
    rest[words..]
        .split(|b| *b == 0)
        .take(i32::from_ne_bytes(*count).max(0) as usize)
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn args(pid: libc::pid_t) -> Vec<String> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let line = line.strip_suffix(b"\0").unwrap_or(&line);
    if line.is_empty() {
        return Vec::new();
    }
    line.split(|b| *b == 0)
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect()
}

// ── Ports ───────────────────────────────────────────────────────────────

/// A TCP port a program waits on for connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Port {
    pub number: u16,
    pub pid: libc::pid_t,
    /// Other computers reach it too, not only this one.
    pub open: bool,
}

/// Without the ports of a server's helpers, which hold them too: the
/// first program is meant.
pub fn servers(mut ports: Vec<Port>, kin: &Kin) -> Vec<Port> {
    let up = |p: &libc::pid_t| kin.get(p).map(|k| k.0);
    let held: Vec<(libc::pid_t, u16)> = ports.iter().map(|p| (p.pid, p.number)).collect();
    ports.retain(|p| {
        let mut above = std::iter::successors(up(&p.pid), up).take(100);
        !above.any(|a| held.contains(&(a, p.number)))
    });
    ports
}

/// The ports these programs listen on, each program's once.
pub fn listening(pids: &[libc::pid_t]) -> Vec<Port> {
    let mut found: Vec<Port> = Vec::new();
    for (pid, number, open) in sockets(pids) {
        match found
            .iter_mut()
            .find(|p| (p.pid, p.number) == (pid, number))
        {
            // One socket for each kind of address.
            Some(p) => p.open |= open,
            None => found.push(Port { number, pid, open }),
        }
    }
    found.sort();
    found
}

#[cfg(target_os = "macos")]
fn sockets(pids: &[libc::pid_t]) -> Vec<(libc::pid_t, u16, bool)> {
    const SOCKET: u32 = 2; // PROX_FDTYPE_SOCKET
    let one = std::mem::size_of::<libc::proc_fdinfo>();
    let mut out = Vec::new();
    for pid in pids {
        let ask = |into: *mut libc::c_void, size: usize| {
            // SAFETY: without a buffer it says how much it needs, then
            // fills in at most that much.
            unsafe { libc::proc_pidinfo(*pid, libc::PROC_PIDLISTFDS, 0, into, size as libc::c_int) }
        };
        let need = ask(std::ptr::null_mut(), 0).max(0) as usize / one;
        let mut files: Vec<libc::proc_fdinfo> = Vec::with_capacity(need);
        let n = ask(files.as_mut_ptr().cast(), need * one).max(0) as usize / one;
        // SAFETY: that many were filled in.
        unsafe { files.set_len(n.min(need)) };
        let sockets = files.iter().filter(|f| f.proc_fdtype == SOCKET);
        out.extend(sockets.filter_map(|f| {
            let (number, open) = listens(*pid, f.proc_fd)?;
            Some((*pid, number, open))
        }));
    }
    out
}

/// Whether a socket waits for connections: its port, and whether other
/// computers reach it.
#[cfg(target_os = "macos")]
fn listens(pid: libc::pid_t, fd: i32) -> Option<(u16, bool)> {
    // `struct socket_fdinfo` of <sys/proc_info.h>, which libc doesn't
    // have; these are its size and the places of what is read here.
    const SIZE: usize = 792;
    const KIND: usize = 256;
    const PORT: usize = 268;
    const FAMILY: usize = 288;
    const ADDRESS: usize = 312;
    const STATE: usize = 344;
    const SOCKET_INFO: libc::c_int = 3; // PROC_PIDFDSOCKETINFO
    const TCP: i32 = 2; // SOCKINFO_TCP
    const LISTEN: i32 = 1; // TSI_S_LISTEN
    let mut info = [0u64; SIZE / 8];
    // SAFETY: the buffer and its size; aligned like the struct.
    let n = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            SOCKET_INFO,
            info.as_mut_ptr().cast(),
            SIZE as libc::c_int,
        )
    };
    if n != SIZE as libc::c_int {
        return None;
    }
    let bytes: Vec<u8> = info.iter().flat_map(|w| w.to_ne_bytes()).collect();
    let int =
        |at: usize| i32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    if int(KIND) != TCP || int(STATE) != LISTEN {
        return None;
    }
    let number = u16::from_be_bytes([bytes[PORT], bytes[PORT + 1]]);
    let address: [u8; 16] = bytes[ADDRESS..ADDRESS + 16].try_into().ok()?;
    let open = match bytes[FAMILY] & 2 {
        // The last four bytes of the place of an IPv6 one.
        0 => address[12] != 127,
        _ => {
            let a = std::net::Ipv6Addr::from(address);
            !a.is_loopback() && !a.to_ipv4_mapped().is_some_and(|a| a.is_loopback())
        }
    };
    Some((number, open))
}

#[cfg(not(target_os = "macos"))]
fn sockets(pids: &[libc::pid_t]) -> Vec<(libc::pid_t, u16, bool)> {
    let known: HashMap<u64, (u16, bool)> = ["tcp", "tcp6"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(format!("/proc/net/{f}")).ok())
        .flat_map(|t| listeners(&t))
        .collect();
    let mut out = Vec::new();
    for pid in pids {
        let files = std::fs::read_dir(format!("/proc/{pid}/fd"));
        for f in files.into_iter().flatten().flatten() {
            let socket = std::fs::read_link(f.path()).ok().and_then(|l| {
                let l = l.to_str()?.strip_prefix("socket:[")?;
                l.strip_suffix(']')?.parse().ok()
            });
            if let Some((number, open)) = socket.and_then(|s: u64| known.get(&s)) {
                out.push((*pid, *number, *open));
            }
        }
    }
    out
}

/// Sockets that listen, from Linux's `/proc/net/tcp` and `tcp6`: the
/// number of each, its port, whether other computers reach it.
#[cfg(any(test, not(target_os = "macos")))]
fn listeners(text: &str) -> Vec<(u64, (u16, bool))> {
    let line = |l: &str| {
        let f: Vec<&str> = l.split_whitespace().collect();
        if *f.get(3)? != "0A" {
            return None;
        }
        let (address, port) = f.get(1)?.split_once(':')?;
        // Words of four bytes, each from its last byte on.
        let here = match address.len() {
            8 => address.ends_with("7F"),
            _ => match address.strip_prefix("0000000000000000") {
                Some("0000000001000000") => true,
                Some(a) => a.starts_with("FFFF0000") && a.ends_with("7F"),
                None => false,
            },
        };
        let port = u16::from_str_radix(port, 16).ok()?;
        Some((f.get(9)?.parse().ok()?, (port, !here)))
    };
    text.lines().filter_map(line).collect()
}

/// Ports from here on are handed out by the system to whoever asks for
/// any: nobody has to know them.
#[cfg(target_os = "macos")]
const ANY: u16 = 49152;
#[cfg(not(target_os = "macos"))]
const ANY: u16 = 32768;

impl Port {
    /// One that somebody chose, to be opened by people.
    pub fn chosen(&self) -> bool {
        self.number < ANY
    }
}

/// A local port's address for a browser: as a program printed it, if it did.
pub fn address(port: u16, printed: &str) -> String {
    let number = port.to_string();
    let mut last = None;
    for (i, _) in printed.match_indices("://") {
        let secure = printed[..i].ends_with("https");
        if !secure && !printed[..i].ends_with("http") {
            continue;
        }
        let rest = &printed[i + 3..];
        let end =
            rest.find(|c: char| c.is_whitespace() || c.is_control() || "\"'`<>│|".contains(c));
        let rest = &rest[..end.unwrap_or(rest.len())];
        let path = rest.find('/').unwrap_or(rest.len());
        let (host, path) = rest.split_at(path);
        let Some((host, port)) = host.rsplit_once(':') else {
            continue;
        };
        // "http://localhost:3000." ends a sentence.
        let (port, path) = match path.is_empty() {
            true => (port.trim_end_matches(['.', ',', ')', ']', ';', ':']), ""),
            false => (port, path.trim_end_matches(['.', ',', ')', ']', ';', ':'])),
        };
        let here = matches!(
            host,
            "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]" | "[::]"
        ) || host.ends_with(".localhost");
        if port != number || !here {
            continue;
        }
        let host = match host {
            "0.0.0.0" | "[::]" => "localhost",
            h => h,
        };
        let scheme = if secure { "https" } else { "http" };
        last = Some(format!("{scheme}://{host}:{port}{path}"));
    }
    last.unwrap_or_else(|| format!("http://localhost:{number}"))
}

/// Asks a program to end, or makes it (`force`), unless another one has
/// its number by now.
pub fn stop(pid: libc::pid_t, started: u64, force: bool) -> Result<(), String> {
    match read(pid) {
        Some(p) if p.started == started => {}
        _ => return Err("It has ended already".into()),
    }
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: a signal to one process, looked at just now.
    match unsafe { libc::kill(pid, signal) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An interactive zsh makes itself the foreground of the terminal it
    /// finds, and whoever runs there can't read a key until it ends.
    #[test]
    fn login_shells_leave_our_terminal_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ring-login-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let limit = Duration::from_secs(5);
        let run = |name: &str, shell: &Path| match name {
            "installed" => drop(crate::agents::installed(&shell.to_string_lossy(), limit)),
            _ => {
                let at = Path::new("/");
                let _ = crate::agenttask::run_in_login_shell(shell, "true", "", at, limit);
            }
        };
        for name in ["installed", "command"] {
            let (shell, note) = (dir.join(name), dir.join(format!("{name}.pid")));
            let script = format!(
                "#!/bin/sh\necho $$ > '{0}.part'\nmv '{0}.part' '{0}'\nsleep 1\n",
                note.display()
            );
            std::fs::write(&shell, script).unwrap();
            std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::thread::scope(|s| {
                s.spawn(|| run(name, &shell));
                let until = Instant::now() + limit;
                let pid = loop {
                    if let Ok(t) = std::fs::read_to_string(&note) {
                        break t.trim().parse::<libc::pid_t>().unwrap();
                    }
                    assert!(Instant::now() < until, "{name}: the shell never ran");
                    std::thread::sleep(Duration::from_millis(5));
                };
                // SAFETY: asks about a process that still sleeps.
                assert_eq!(unsafe { libc::getsid(pid) }, pid, "{name}");
            });
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_what_a_program_uses() {
        let me = std::process::id() as libc::pid_t;
        let spent = || {
            // SAFETY: fills in the struct.
            let mut u: libc::rusage = unsafe { std::mem::zeroed() };
            unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
            let one = |t: libc::timeval| {
                Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64)
            };
            one(u.ru_utime) + one(u.ru_stime)
        };
        let until = Instant::now() + Duration::from_millis(60);
        while Instant::now() < until {
            std::hint::black_box(0);
        }
        let a = spent();
        let p = read(me).unwrap();
        let b = spent();
        // Linux counts in hundredths of a second.
        let step = Duration::from_millis(20);
        assert!(
            p.spent + step >= a && p.spent <= b + step,
            "{a:?} {p:?} {b:?}"
        );
        // SAFETY: a number.
        assert_eq!(p.parent, unsafe { libc::getppid() });
        assert!(p.memory > 1_000_000 && p.memory < 1 << 36, "{p:?}");
        assert_eq!(read(me).unwrap().started, p.started);
        assert_eq!(read(-5), None);
        assert_eq!(args(me), std::env::args().collect::<Vec<_>>());
    }

    #[test]
    fn measures_between_two_readings() {
        let p = |pid, started, ms| Proc {
            pid,
            started,
            spent: Duration::from_millis(ms),
            ..Proc::default()
        };
        let mut m = Meter::default();
        let t = Instant::now();
        let load = |l: Vec<(Proc, Option<f32>)>| l.into_iter().map(|p| p.1).collect::<Vec<_>>();
        assert_eq!(load(m.compare(vec![p(1, 1, 5000)], t)), [None]);
        let t = t + Duration::from_secs(2);
        // One went on, one is new, one has a used number.
        let l = vec![p(1, 1, 6000), p(2, 7, 500)];
        assert_eq!(load(m.compare(l, t)), [Some(50.0), Some(25.0)]);
        let t = t + Duration::from_secs(1);
        assert_eq!(load(m.compare(vec![p(2, 9, 100)], t)), [Some(10.0)]);
        // No time passed: nothing to say.
        assert_eq!(load(m.compare(vec![p(2, 9, 100)], t)), [None]);
    }

    #[test]
    fn finds_who_listens() {
        use std::net::TcpListener;
        let me = std::process::id() as libc::pid_t;
        let port = |l: &TcpListener| l.local_addr().unwrap().port();
        let here = TcpListener::bind("127.0.0.1:0").unwrap();
        let six = TcpListener::bind("[::1]:0");
        let wide = TcpListener::bind("0.0.0.0:0").unwrap();
        // Connected, not listening.
        let _to = std::net::TcpStream::connect(here.local_addr().unwrap()).unwrap();
        let found = listening(&[me]);
        let open = |n: u16| {
            let mut l = found.iter().filter(|p| p.number == n);
            let one = l.next().map(|p| (p.pid, p.open));
            assert!(l.next().is_none());
            one
        };
        assert_eq!(open(port(&here)), Some((me, false)));
        assert_eq!(open(port(&wide)), Some((me, true)));
        if let Ok(six) = &six {
            assert_eq!(open(port(six)), Some((me, false)));
        }
        let number = port(&here);
        drop(here);
        assert!(!listening(&[me]).iter().any(|p| p.number == number));
        assert_eq!(listening(&[]), []);
    }

    #[test]
    fn knows_whose_a_program_is() {
        // A shell, its server with a helper, and one left alone.
        let kin: Kin = [
            (1, (0, 0)),
            (10, (1, 5)),
            (11, (10, 5)),
            (12, (11, 0)),
            (13, (1, 5)),
            (14, (1, 0)),
            (20, (11, 6)),
            (21, (20, 6)),
        ]
        .into();
        let mut r = Roots::default();
        r.add(10, 0, true, &kin);
        r.add(20, 1, true, &kin);
        let of: Vec<Option<usize>> = [10, 11, 12, 13, 14, 20, 21, 99]
            .iter()
            .map(|p| r.of(*p, &kin))
            .collect();
        let (a, b) = (Some(0), Some(1));
        assert_eq!(of, [a, a, a, a, None, b, b, None]);
        let port = |number, pid| Port {
            number,
            pid,
            open: false,
        };
        let found = vec![port(80, 11), port(80, 12), port(80, 14), port(90, 12)];
        let left = [port(80, 11), port(80, 14), port(90, 12)];
        assert_eq!(servers(found, &kin), left);
        let me = std::process::id() as libc::pid_t;
        // SAFETY: a number.
        assert_eq!(super::kin()[&me].0, unsafe { libc::getppid() });
    }

    #[test]
    fn reads_linux_files() {
        let stat =
            "42 (my (odd) name) S 7 42 42 34816 42 4194304 1 0 0 0 150 50 0 0 20 0 1 0 9000 1 1";
        let p = from_proc(42, stat, "1000 300 100 1 0 1 0", (100, 4096)).unwrap();
        assert_eq!((p.pid, p.parent, p.tty, p.started), (42, 7, 34816, 9000));
        assert_eq!(p.name, "my (odd) name");
        assert_eq!((p.spent, p.memory), (Duration::from_secs(2), 200 * 4096));
        let gone = stat.replace(") S ", ") Z ");
        assert_eq!(from_proc(42, &gone, "0 0 0", (100, 4096)), None);
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 777 1 0\n   1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 778 1 0\n   2: 0100007F:1435 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 779 1 0\n";
        assert_eq!(listeners(tcp), [(777, (5173, false)), (778, (3000, true))]);
        let row = |a: &str| format!("   0: {a}:1F90 {a}:0000 0A 0:0 0:0 0 1000 0 9 1");
        for (address, open) in [
            ("00000000000000000000000001000000", false),
            ("0000000000000000FFFF00000100007F", false),
            ("00000000000000000000000000000000", true),
            ("0000000000000000FFFF00000101A8C0", true),
        ] {
            assert_eq!(listeners(&row(address)), [(9, (8080, open))], "{address}");
        }
    }

    #[test]
    fn opens_the_address_that_was_printed() {
        let p = |number| Port {
            number,
            pid: 1,
            open: false,
        };
        assert_eq!(address(3000, ""), "http://localhost:3000");
        let vite = "  VITE v5.2.0  ready in 320 ms\n\n  ➜  Local:   http://localhost:5173/app/\n  ➜  Network: http://192.168.1.5:5173/app/\n";
        assert_eq!(address(5173, vite), "http://localhost:5173/app/");
        assert_eq!(address(517, vite), "http://localhost:517");
        let text = "Serving on https://0.0.0.0:8443. See http://x.localhost:8000/a?b=1, or http://[::1]:9000";
        assert_eq!(address(8443, text), "https://localhost:8443");
        assert_eq!(address(8000, text), "http://x.localhost:8000/a?b=1");
        assert_eq!(address(9000, text), "http://[::1]:9000");
        // The last one printed is the one that runs now.
        let twice = "http://localhost:3000/old\nhttps://localhost:3000/new";
        assert_eq!(address(3000, twice), "https://localhost:3000/new");
        // Not this computer's, and not to be trusted with a click.
        let far = "http://localhost:3000@evil.example:3000/ http://evil.example:3000/";
        assert_eq!(address(3000, far), "http://localhost:3000");
        assert!(p(5173).chosen() && !p(51681).chosen());
    }

    #[test]
    fn stops_only_the_program_that_was_meant() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let started = read(pid).unwrap().started;
        assert!(stop(pid, started + 1, true).is_err());
        assert_eq!(child.try_wait().unwrap(), None);
        stop(pid, started, false).unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(stop(pid, started, false).is_err());
    }

    #[test]
    fn knows_whose_child_it_is() {
        let me = std::process::id() as libc::pid_t;
        // Prints its child's number, then waits for it.
        let mut shell = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let out = shell.stdout.take().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line).unwrap();
        let (sh, sleep) = (shell.id() as libc::pid_t, line.trim().parse().unwrap());
        let known = [
            under(sleep, &[sh]),
            under(sleep, &[me]),
            under(sh, &[sleep]),
            under(sleep, &[]),
        ];
        // SAFETY: the two processes made here.
        unsafe { libc::kill(sleep, libc::SIGKILL) };
        shell.kill().unwrap();
        shell.wait().unwrap();
        assert_eq!(known, [true, true, false, false]);
        assert!(under(me, &[me]));
    }

    #[test]
    fn finds_who_works_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("ring-procs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let dir = dir.canonicalize().unwrap();
        assert!(all().contains(&(std::process::id() as libc::pid_t)));
        assert_eq!(inside(&dir, &dir), []);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(dir.join("in"))
            .spawn()
            .unwrap();
        let found = inside(&dir, &dir);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(found, [(child.id() as libc::pid_t, "sleep".to_string())]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
