//! `ring edit [file[:line[:col]]...]`: a code editor that runs in a
//! Ringmaster pane (any terminal works; ⌘ keys need Ringmaster or a
//! kitty-protocol terminal). Keys like Zed / VS Code on macOS.
//!
//! Ringmaster side: the editor sets private mode ?7502, so the window sends
//! it ⌘ keys (except quit, windows, tabs...: `keybind::kept_from_programs`)
//! and takes menu shortcuts off while it has the focus.

pub mod buffer;
pub mod edit;
pub mod format;
pub mod keys;
pub mod saving;
pub mod screen;
pub mod syntax;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use edit::{Clipboard, Doc, Editor};
use keys::{Decoder, Event};

pub const HELP: &str = "ring edit: a code editor in the terminal

Usage: ring edit [file[:line[:col]]...]

Keys (⌘ needs Ringmaster or a kitty-protocol terminal):
  ⌘S save        ⌘⇧S save as     ⌘P open a file   Ctrl+Q quit
  ⌘Z undo        ⌘⇧Z redo        ⌘F find          ⌘⌥F replace
  ⌘G next match  ⌘⇧G previous    Ctrl+G go to line
  ⌘D add next occurrence         ⌘⇧L all occurrences
  ⌥-click / Ctrl+⇧↑↓ add a cursor  Esc one cursor
  ⌘/ comment     ⌘] ⌘[ indent    ⌥↑↓ move lines   ⇧⌥↑↓ copy lines
  ⌘⇧K delete line  ⌘L select line  ⌘↩ line below   ⌘⇧↩ line above
  ⌥←→ words      ⌘←→ line ends   ⌘↑↓ file ends    ⌥⌫ word  ⌘⌫ to line start
  ⌘C ⌘X ⌘V copy, cut, paste (whole lines without a selection)
  Ctrl+PageUp/PageDown switch open files   Ctrl+⇧W close file
  F1 (⌘⇧A) all commands   ⌘⇧O go to symbol   Ctrl+- / Ctrl+⇧- back / forward
  Ctrl+M matching bracket  Ctrl+⇧→ / Ctrl+⇧← expand / shrink selection
  Ctrl+J join lines   Ctrl+T transpose   F9 sort lines
  ⌘K then ⌘U upper case, ⌘L lower case, ⌘D skip occurrence, ⌘X trim spaces,
           ⌘C copy with file and lines (for an agent)
  ⌘> send the selection to an agent (in Ringmaster)
  ⌘P searches path parts in any order (parser src), with optional :line:column.
  Type :line in ⌘P to jump within the current file.
  Saving trims trailing spaces (not in Markdown) and ends the file with a newline.
  ⌘⇧I format the file

The status row has buttons: Save, Format, and Autosave (off, when you leave the
file or the pane, a second after you stop typing). The same in Ringmaster's
Settings > Editor, or in config.toml: editor_autosave, editor_format_on_save,
and formatters of your own under [formatters].
";

pub(crate) struct Pb;

impl Clipboard for Pb {
    fn get(&mut self) -> String {
        crate::os::clipboard_command(true)
            .and_then(|mut c| c.output().ok())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    fn set(&mut self, text: &str) {
        use std::process::Stdio;
        let Some(mut cmd) = crate::os::clipboard_command(false) else {
            return;
        };
        if let Ok(mut child) = cmd.stdin(Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }
}

/// `path:line:col` → (path, line, col), when the file itself has no
/// colon in its name.
fn split_place(arg: &str) -> (PathBuf, Option<(usize, usize)>) {
    if Path::new(arg).exists() {
        return (PathBuf::from(arg), None);
    }
    let (path, place) = place_suffix(arg);
    (path.into(), place)
}

pub(crate) fn place_suffix(arg: &str) -> (&str, Option<(usize, usize)>) {
    let Some((prefix, last)) = arg.rsplit_once(':') else {
        return (arg, None);
    };
    let Ok(n) = last.parse::<usize>() else {
        return (arg, None);
    };
    if let Some((path, line)) = prefix.rsplit_once(':')
        && let Ok(line) = line.parse::<usize>()
    {
        return (path, Some((line, n)));
    }
    (prefix, Some((n, 1)))
}

/// Started from Ringmaster's Files: a file it can't open is said in the
/// pane, which then waits for a key (else the tab would close at once).
pub const HOLD_ERRORS: &str = "--hold-errors";

/// Says `e` and waits for a key, for `--hold-errors`.
fn hold_error(e: &str) {
    print!("ring edit: {e}\r\n");
    wait_for_key();
}

/// After an error, so that its pane doesn't close with it.
pub fn wait_for_key() {
    print!("Press any key to close.");
    let _ = std::io::stdout().flush();
    if let Ok(_restore) = raw_mode() {
        let _ = std::io::stdin().read(&mut [0u8; 16]);
    }
}

pub(crate) static RESIZED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_winch(_: libc::c_int) {
    RESIZED.store(true, Ordering::Relaxed);
}

pub(crate) fn term_size() -> (usize, usize) {
    // SAFETY: TIOCGWINSZ fills a winsize; stdout is the terminal.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    (80, 24)
}

/// Puts the terminal back as it was (raw mode off, modes reset).
pub(crate) struct Restore {
    pub(crate) termios: libc::termios,
}

pub(crate) const ENTER: &str =
    "\x1b[?1049h\x1b[?7505h\x1b[>29u\x1b[?7502h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[6 q\x1b[2J";
pub(crate) const LEAVE: &str = "\x1b[?1004l\x1b[?1006l\x1b[?1002l\x1b[?2004l\x1b[?7502l\x1b[?7505l\x1b[<u\x1b[0 q\x1b[?25h\x1b[?1049l";

impl Drop for Restore {
    fn drop(&mut self) {
        let mut out = std::io::stdout();
        let _ = out.write_all(LEAVE.as_bytes());
        let _ = out.flush();
        // SAFETY: restoring the attributes read at start.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &self.termios);
        }
    }
}

pub(crate) fn raw_mode() -> Result<Restore, String> {
    // SAFETY: plain termios calls on stdin.
    unsafe {
        if libc::isatty(libc::STDIN_FILENO) == 0 || libc::isatty(libc::STDOUT_FILENO) == 0 {
            return Err("needs a terminal".into());
        }
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut t) != 0 {
            return Err("can't read the terminal's settings".into());
        }
        let saved = t;
        libc::cfmakeraw(&mut t);
        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &t) != 0 {
            return Err("can't set the terminal to raw mode".into());
        }
        // Resizes interrupt poll (no SA_RESTART).
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_winch as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGWINCH, &sa, std::ptr::null_mut());
        Ok(Restore { termios: saved })
    }
}

/// Waits for input up to `timeout` (None = forever); true = readable.
pub(crate) fn wait_input(timeout: Option<Duration>) -> bool {
    let mut fds = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128) as i32);
    // SAFETY: one pollfd for stdin.
    let n = unsafe { libc::poll(&mut fds, 1, ms) };
    n > 0 && fds.revents & (libc::POLLIN | libc::POLLHUP) != 0
}

/// Files changed on disk (an agent edited them): reloaded when not
/// changed here, else a note.
fn check_disk(ed: &mut Editor) {
    // Every doc's news, not just the last one's.
    let mut notes = Vec::new();
    for d in &mut ed.docs {
        // Renamed (Files → Rename): keep editing it under its new name.
        let old = d.name();
        if d.follow_rename().is_some() {
            notes.push(format!("{old} was renamed to {}", d.name()));
            continue;
        }
        let Some(path) = d.path.clone() else { continue };
        let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
            // Only news: saving still asks first (`Doc::save`).
            if d.entry.is_some() && !d.gone_noted {
                d.gone_noted = true;
                notes.push(format!("{old} was moved or deleted"));
            }
            continue;
        };
        d.gone_noted = false;
        if d.mtime.is_none_or(|t| t == mtime) {
            d.mtime.get_or_insert(mtime);
            continue;
        }
        d.mtime = Some(mtime);
        if d.buf.modified() {
            notes.push(format!("{} changed on disk (yours kept)", d.name()));
            continue;
        }
        if let Ok(fresh) = Doc::open(&path) {
            let (top, left) = (d.top, d.left);
            let sels = d.sels.clone();
            let primary = d.primary;
            *d = fresh;
            d.top = top.min(d.buf.line_count().saturating_sub(1));
            d.left = left;
            d.sels = sels
                .into_iter()
                .map(|mut s| {
                    s.anchor = d.buf.clamp(s.anchor);
                    s.head = d.buf.clamp(s.head);
                    s
                })
                .collect();
            d.primary = primary.min(d.sels.len() - 1);
            notes.push(format!("{} reloaded from disk", d.name()));
        }
    }
    if !notes.is_empty() {
        ed.say(notes.join(" · "));
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return 0;
    }
    let hold = args.iter().any(|a| a == HOLD_ERRORS);
    let args: Vec<String> = args.iter().filter(|a| *a != HOLD_ERRORS).cloned().collect();
    let args = &args[..];
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut docs = Vec::new();
    let mut jump: Option<(usize, usize)> = None;
    for a in args {
        let (path, place) = split_place(a);
        let path = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        if path.is_dir() {
            continue;
        }
        match Doc::open(&path) {
            Ok(d) => {
                if jump.is_none() {
                    jump = place;
                }
                docs.push(d);
            }
            Err(e) => {
                if hold {
                    hold_error(&e);
                } else {
                    eprintln!("ring edit: {e}");
                }
                return 1;
            }
        }
    }
    // The project: a folder given, else the git repository, else here.
    let root = args
        .iter()
        .map(|a| cwd.join(a))
        .find(|p| p.is_dir())
        .or_else(|| {
            let start = docs
                .first()
                .and_then(|d| d.path.as_ref()?.parent().map(Path::to_path_buf))
                .unwrap_or(cwd.clone());
            start
                .ancestors()
                .find(|a| a.join(".git").exists())
                .map(Path::to_path_buf)
        })
        .unwrap_or(cwd);
    let open_finder = docs.is_empty();
    let mut ed = Editor::new(docs, root, Box::new(Pb));
    if let Some((l, c)) = jump {
        let d = ed.doc();
        let p = d
            .buf
            .clamp(buffer::Pos::new(l.saturating_sub(1), c.saturating_sub(1)));
        d.sels = vec![edit::Sel::at(p)];
    }
    if open_finder {
        ed.prompt = Some(edit::Prompt::Finder {
            query: edit::Field::default(),
            selected: 0,
            mode: edit::Pick::Files,
        });
    }
    let restore = match raw_mode() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ring edit: {e}");
            return 1;
        }
    };
    // A panic leaves a usable terminal.
    let saved = restore.termios;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut out = std::io::stdout();
        let _ = out.write_all(LEAVE.as_bytes());
        let _ = out.flush();
        // SAFETY: restoring the attributes read at start.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &saved);
        }
        default_hook(info);
    }));
    let code = event_loop(&mut ed);
    drop(restore);
    code
}

fn event_loop(ed: &mut Editor) -> i32 {
    let mut out = std::io::stdout();
    let mut stdin = std::io::stdin();
    let _ = out.write_all(ENTER.as_bytes());
    // Focus in and out, for autosave.
    let _ = out.write_all(b"\x1b[?1004h");
    let _ = out.write_all(crate::tui::ASK_COLORS);
    let mut settings = saving::PrefsFile::default();
    if let Some(p) = settings.fresh() {
        ed.saving.take(p);
    }
    let mut screen = screen::Screen::default();
    let mut decoder = Decoder::default();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_disk = Instant::now();
    {
        let (rows, cols) = (term_size().1.saturating_sub(1), term_size().0);
        ed.rows = rows;
        ed.cols = cols;
        let (r, c) = (ed.rows, ed.cols);
        ed.doc().scroll_into_view(r, c);
        if ed.doc_ref().head().line > 0 {
            let l = ed.doc_ref().head().line;
            ed.doc().top = l.saturating_sub(r / 3);
        }
    }
    loop {
        let (w, h) = term_size();
        let frame = screen.frame(ed, w, h);
        if out.write_all(&frame).and_then(|_| out.flush()).is_err() {
            return 1;
        }
        if let Some(action) = ed.ask.take()
            && let Err(e) = crate::tui::window::act(action)
        {
            ed.say(&e);
        }
        if let Some((key, value)) = ed.saving.set.take() {
            match crate::settings::save(key, &value) {
                // The window and its Settings read it again; without a
                // window there is nobody to tell.
                Ok(()) => drop(crate::tui::window::act("reload_config".into())),
                Err(e) => ed.say(format!("Setting not saved: {e}")),
            }
        }
        if ed.quit {
            return 0;
        }
        // A resize that came while drawing: draw again at the new size
        // (poll would only wake for the next key).
        if RESIZED.swap(false, Ordering::Relaxed) {
            screen.invalidate();
            let _ = out.write_all(b"\x1b[2J");
            continue;
        }
        // Wake for: a lone Esc, a message to clear, files to check.
        let mut timeout = Duration::from_secs(2);
        if decoder.pending() {
            timeout = Duration::from_millis(25);
        }
        if let Some(t) = ed.wake(Instant::now()) {
            timeout = timeout.min(t);
        }
        let ready = wait_input(Some(timeout));
        if RESIZED.swap(false, Ordering::Relaxed) {
            screen.invalidate();
            let _ = out.write_all(b"\x1b[2J");
        }
        let mut events = Vec::new();
        if ready {
            match stdin.read(&mut buf) {
                Ok(0) => return 0,
                Ok(n) => events = decoder.feed(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return 1,
            }
        } else {
            events = decoder.flush();
        }
        for e in events {
            match e {
                Event::Key(k) => ed.key(&k),
                Event::Paste(t) => ed.paste_event(&t),
                Event::Focus(false) => ed.left(),
                // The theme may be another one now.
                Event::Focus(true) => drop(out.write_all(crate::tui::ASK_COLORS)),
                Event::Osc(s) => {
                    if let Some(place) = crate::tui::tool::place(&s) {
                        let (path, at) = split_place(place);
                        ed.show(&path, at);
                    } else {
                        crate::tui::learn_color(&s, &mut ed.colors);
                    }
                }
                Event::Mouse {
                    kind,
                    col,
                    row,
                    mods,
                    ..
                } => ed.mouse(kind, col, row, mods),
            }
        }
        if last_disk.elapsed() >= Duration::from_secs(1) {
            last_disk = Instant::now();
            check_disk(ed);
            if let Some(p) = settings.fresh() {
                ed.saving.take(p);
            }
        }
        ed.tick(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoClip;
    impl edit::Clipboard for NoClip {
        fn get(&mut self) -> String {
            String::new()
        }
        fn set(&mut self, _: &str) {}
    }

    #[test]
    fn the_poll_tells_of_every_deleted_file_and_consents_to_nothing() {
        let dir = std::env::temp_dir().join(format!("ring-poll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, c) = (dir.join("a.txt"), dir.join("c.txt"));
        std::fs::write(&a, "a\n").unwrap();
        std::fs::write(&c, "c\n").unwrap();
        let docs = vec![Doc::open(&a).unwrap(), Doc::open(&c).unwrap()];
        let mut ed = Editor::new(docs, dir.clone(), Box::new(NoClip));
        ed.docs[0].type_text("X");
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&c).unwrap();
        check_disk(&mut ed);
        let said = ed.message().unwrap_or_default().to_string();
        assert!(said.contains("a.txt") && said.contains("c.txt"), "{said}");
        assert!(ed.docs[0].save().is_err(), "the first ⌘S still asks");
        assert!(!a.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn splits_line_and_column_from_arguments() {
        assert_eq!(
            split_place("/nope/a.rs:12"),
            (PathBuf::from("/nope/a.rs"), Some((12, 1)))
        );
        assert_eq!(
            split_place("/nope/a.rs:12:4"),
            (PathBuf::from("/nope/a.rs"), Some((12, 4)))
        );
        assert_eq!(
            split_place("/nope/a.rs"),
            (PathBuf::from("/nope/a.rs"), None)
        );
        assert_eq!(
            split_place("/nope/a:b.rs"),
            (PathBuf::from("/nope/a:b.rs"), None)
        );
    }
}
