//! `ring browse [URL]`: a web page in a pane. The program only keeps the
//! pane's state; Ringmaster's window draws the page (`webview.rs`). Where
//! pages can't be drawn (another terminal, Linux) the address opens in the
//! system's browser.

pub mod notes;
pub mod view;
pub mod wire;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use view::Page;
use wire::{Input, Op, Typed};

/// How long a terminal has to say that it draws pages.
const HELLO: Duration = Duration::from_millis(700);

/// How a session file keeps a browser pane beside its chats ("@browse
/// URL"); no agent is called like this.
pub const SAVED: &str = "@browse";
/// How presets and archives name one; the address follows.
pub const COMMAND: &str = "ring browse ";

const HELP: &str = "ring browse [URL]
A web page in a Ringmaster pane: a toolbar, and notes on parts of the page for an agent.
URL may be an address (localhost:3000, example.com) or words to search for.
In other terminals and on Linux the address opens in the system's browser.
Ctrl+C closes it.";

/// Whether a program with these words is `ring browse`. Anything printed can
/// hold the escape sequence that shows a page: only this program may.
pub fn is_browse(args: &[String]) -> bool {
    let [program, browse, ..] = args else {
        return false;
    };
    let name = std::path::Path::new(program).file_name();
    name.is_some_and(|n| n == "ring") && browse == "browse"
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return 0;
    }
    let url = match view::address(&args.join(" ")) {
        Ok(u) => u,
        Err(why) => {
            eprintln!("ring browse: {why}");
            return 2;
        }
    };
    let raw = crate::editor::raw_mode();
    let Ok(restore) = raw else {
        return outside(&url);
    };
    let mut decoder = wire::Decoder::default();
    if !asks(&mut decoder) {
        drop(restore);
        return outside(&url);
    }
    let mut page = Page::new(&url);
    show(&page);
    let mut buf = [0u8; 4096];
    'program: loop {
        let n = match std::io::stdin().read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut changed = false;
        for typed in decoder.feed(&buf[..n]) {
            match typed {
                Typed::Input(i) => changed |= page.apply(i),
                Typed::Quit => break 'program,
            }
        }
        if changed {
            show(&page);
        }
    }
    write(&wire::encode(&Op::Close));
    drop(restore);
    0
}

/// Whether the terminal draws pages.
fn asks(decoder: &mut wire::Decoder) -> bool {
    // The alternate screen: putting the terminal back leaves it, so the
    // shell's own screen returns as it was.
    write(b"\x1b[?1049h");
    write(wire::QUERY.as_bytes());
    let until = Instant::now() + HELLO;
    let mut buf = [0u8; 256];
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        if !crate::editor::wait_input(Some(left)) {
            break;
        }
        let Ok(n) = std::io::stdin().read(&mut buf) else {
            break;
        };
        if n == 0 {
            break;
        }
        if decoder
            .feed(&buf[..n])
            .contains(&Typed::Input(Input::Hello))
        {
            return true;
        }
    }
    false
}

/// The state for the window, and in words under it for `ring read`.
fn show(page: &Page) {
    let mut out = wire::encode(&Op::Show { page: page.clone() });
    let name = page.name();
    let url = view::plain_line(&page.url, 500);
    out.extend(
        format!("\x1b]2;{name}\x1b\\\x1b[H\x1b[2JBrowser: {url}\r\nCtrl+C closes it.\r\n")
            .into_bytes(),
    );
    write(&out);
}

fn write(bytes: &[u8]) {
    let mut out = std::io::stdout();
    // A terminal that is gone ends the program at its next read.
    let _ = out.write_all(bytes).and_then(|()| out.flush());
}

/// Opens the address in the system's browser and says so.
fn outside(url: &str) -> i32 {
    if url == view::BLANK {
        println!("Web pages show only in Ringmaster's window on macOS.");
        return 1;
    }
    match crate::os::open_command().arg(url).spawn() {
        Ok(_) => {
            println!("This terminal can't show web pages: opened {url} in the system's browser.");
            0
        }
        Err(e) => {
            eprintln!("ring browse: couldn't open {url}: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ring_browse_may_show_pages() {
        let is = |line: &str| {
            let args: Vec<String> = line.split(' ').map(String::from).collect();
            is_browse(&args)
        };
        assert!(is("ring browse"));
        assert!(is(
            "/Applications/Ringmaster.app/Contents/MacOS/ring browse localhost:1"
        ));
        for other in [
            "cat page.txt",
            "ring",
            "ring attach t5",
            "ssh host ring browse",
            "string browse",
        ] {
            assert!(!is(other), "{other}");
        }
    }
}
