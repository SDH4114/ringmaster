//! The status area at the right end of the tab row (like Herdr's
//! `tab_bar_right`): `tab_bar_status = "zoom space time host command"`.
//! Items: `zoom` (shown while a pane is zoomed), `space` (the space's
//! name), `resources` (what everything in the terminals takes), `awake`
//! (shown while the computer is kept from sleeping), `time` or `time:<strftime format>`, `host` (the SSH machine of a space on one), `command` (the last
//! line of `tab_bar_command`, re-run every `tab_bar_command_interval`
//! seconds), and any other word as plain text.

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Zoom,
    Space,
    Resources,
    Awake,
    Time(String),
    Host,
    Command,
    Text(String),
}

pub fn parse(spec: &str) -> Vec<Item> {
    spec.split_whitespace()
        .map(|w| match w {
            "zoom" => Item::Zoom,
            "space" => Item::Space,
            "resources" => Item::Resources,
            "awake" => Item::Awake,
            "time" => Item::Time("%H:%M".into()),
            "host" => Item::Host,
            "command" => Item::Command,
            other => match other.strip_prefix("time:") {
                Some(fmt) => Item::Time(fmt.to_string()),
                None => Item::Text(other.to_string()),
            },
        })
        .collect()
}

pub struct Ctx<'a> {
    pub zoomed: bool,
    pub space: &'a str,
    pub resources: &'a str,
    pub awake: bool,
    pub command: &'a str,
    pub host: &'a str,
    /// Unix time (seconds).
    pub now: i64,
}

/// The texts to show, in order; empty items are left out.
pub fn texts(items: &[Item], ctx: &Ctx) -> Vec<String> {
    items
        .iter()
        .map(|it| match it {
            Item::Zoom if ctx.zoomed => "ZOOM".to_string(),
            Item::Zoom => String::new(),
            Item::Space => ctx.space.to_string(),
            Item::Resources => ctx.resources.to_string(),
            Item::Awake if ctx.awake => "awake".to_string(),
            Item::Awake => String::new(),
            Item::Time(fmt) => strftime(fmt, ctx.now),
            Item::Host => ctx.host.to_string(),
            Item::Command => ctx.command.to_string(),
            Item::Text(t) => t.clone(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Local time formatted with C strftime.
pub fn strftime(fmt: &str, t: i64) -> String {
    let Ok(cfmt) = std::ffi::CString::new(fmt) else {
        return String::new();
    };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt: libc::time_t = t as libc::time_t;
    // SAFETY: localtime_r writes into our tm; strftime writes at most
    // buf.len() bytes into buf.
    unsafe {
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return String::new();
        }
        let mut buf = [0u8; 128];
        let n = libc::strftime(buf.as_mut_ptr().cast(), buf.len(), cfmt.as_ptr(), &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

/// The last non-empty line of a command's output, without terminal
/// escape sequences and control characters.
pub fn last_line(output: &str) -> String {
    let line = output
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI: ESC [ ... final byte; other ESC x: skip one.
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.trim().chars().take(60).collect()
}

/// Runs `command` (`/bin/sh -lc`) every `interval` seconds on its own
/// thread, killing a run after `interval` seconds; each result goes to
/// `send` (an empty string after a failure). Stops when `send` says no.
pub fn spawn_runner(
    command: String,
    interval: f64,
    send: impl Fn(String) -> bool + Send + 'static,
) {
    std::thread::spawn(move || {
        let every = std::time::Duration::from_secs_f64(interval.max(1.0));
        loop {
            let text = run_once(&command, every);
            if !send(text) {
                return;
            }
            std::thread::sleep(every);
        }
    });
}

fn run_once(command: &str, timeout: std::time::Duration) -> String {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new("/bin/sh")
        .args(["-lc", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                if let Some(mut so) = child.stdout.take() {
                    use std::io::Read;
                    let _ = so.read_to_string(&mut out);
                }
                return if status.success() {
                    last_line(&out)
                } else {
                    String::new()
                };
            }
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_and_texts() {
        let items = parse("zoom space time:%Y host prod command resources awake");
        assert_eq!(items[2], Item::Time("%Y".into()));
        assert_eq!(items[4], Item::Text("prod".into()));
        let ctx = Ctx {
            zoomed: false,
            space: "ring",
            resources: "",
            awake: false,
            command: "",
            host: "mac",
            now: 1_700_000_000,
        };
        let t = texts(&items, &ctx);
        assert_eq!(t[0], "ring", "zoom hidden, empty command dropped");
        assert_eq!(t[1].len(), 4, "a year: {t:?}");
        assert_eq!(&t[2..], ["mac", "prod"]);
        let zoomed = Ctx {
            zoomed: true,
            resources: "2 GB",
            awake: true,
            ..ctx
        };
        let t = texts(&items, &zoomed);
        assert_eq!(t[0], "ZOOM");
        assert_eq!(&t[5..], ["2 GB", "awake"]);
    }

    #[test]
    fn last_line_strips_escapes() {
        assert_eq!(last_line("a\n\x1b[31mred\x1b[0m ok\n\n"), "red ok");
        assert_eq!(last_line(""), "");
    }

    #[test]
    fn command_runs_and_times_out() {
        let d = std::time::Duration::from_secs(5);
        assert_eq!(run_once("echo one; echo two", d), "two");
        assert_eq!(run_once("exit 3", d), "");
        let t = std::time::Instant::now();
        assert_eq!(
            run_once("sleep 5", std::time::Duration::from_millis(200)),
            ""
        );
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
    }
}
