//! Other apps for a folder or a file: the editors and Git tools found on
//! this computer and those the person names (`open_in`), and the pages a
//! space has on the web.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub name: String,
    /// The app's bundle, or its program.
    pub at: PathBuf,
}

/// Shown name and the bundle's name.
#[cfg(target_os = "macos")]
const KNOWN: &[(&str, &str)] = &[
    ("Zed", "Zed"),
    ("VS Code", "Visual Studio Code"),
    ("Cursor", "Cursor"),
    ("Windsurf", "Windsurf"),
    ("Sublime Text", "Sublime Text"),
    ("Xcode", "Xcode"),
    ("IntelliJ IDEA", "IntelliJ IDEA"),
    ("IntelliJ IDEA CE", "IntelliJ IDEA CE"),
    ("PyCharm", "PyCharm"),
    ("PyCharm CE", "PyCharm CE"),
    ("WebStorm", "WebStorm"),
    ("RustRover", "RustRover"),
    ("CLion", "CLion"),
    ("GoLand", "GoLand"),
    ("Android Studio", "Android Studio"),
    ("Nova", "Nova"),
    ("BBEdit", "BBEdit"),
    ("TextMate", "TextMate"),
    ("GitHub Desktop", "GitHub Desktop"),
    ("Fork", "Fork"),
    ("Tower", "Tower"),
    ("Sourcetree", "Sourcetree"),
];

/// Shown name and the program.
#[cfg(not(target_os = "macos"))]
const KNOWN: &[(&str, &str)] = &[
    ("Zed", "zed"),
    ("Zed", "zeditor"),
    ("VS Code", "code"),
    ("VSCodium", "codium"),
    ("Cursor", "cursor"),
    ("Sublime Text", "subl"),
    ("IntelliJ IDEA", "idea"),
    ("PyCharm", "pycharm"),
    ("WebStorm", "webstorm"),
    ("RustRover", "rustrover"),
    ("CLion", "clion"),
    ("GitHub Desktop", "github-desktop"),
];

/// The system's own: Finder, or the desktop's file manager.
pub const FILES: &str = if cfg!(target_os = "macos") {
    "Finder"
} else {
    "File Manager"
};

/// The apps there are, the person's own first.
pub fn apps(named: &[String]) -> Vec<App> {
    let home = dirs::home_dir().unwrap_or_default();
    let (dirs, end): (Vec<PathBuf>, _) = if cfg!(target_os = "macos") {
        let dirs = vec![
            "/Applications".into(),
            home.join("Applications"),
            "/System/Applications".into(),
            "/Applications/Utilities".into(),
            "/System/Applications/Utilities".into(),
        ];
        (dirs, ".app")
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        dirs.extend([home.join(".local/bin"), "/snap/bin".into()]);
        (dirs, "")
    };
    found(named, KNOWN, &dirs, end)
}

fn found(named: &[String], known: &[(&str, &str)], dirs: &[PathBuf], end: &str) -> Vec<App> {
    let named = named.iter().map(|n| {
        let n = n.trim().trim_end_matches(".app");
        let shown = known.iter().find(|(s, f)| *f == n || *s == n);
        shown.copied().unwrap_or((n, n))
    });
    let mut out: Vec<App> = Vec::new();
    for (name, file) in named.chain(known.iter().copied()) {
        // A name, not a path.
        if file.is_empty() || file.contains('/') || out.iter().any(|a| a.name == name) {
            continue;
        }
        let mut places = dirs.iter().map(|d| d.join(format!("{file}{end}")));
        if let Some(at) = places.find(|p| p.exists()) {
            out.push(App {
                name: name.to_string(),
                at,
            });
        }
    }
    out
}

/// Opens `path` in the app called `name`.
pub fn open(name: &str, path: &Path, named: &[String]) -> Result<(), String> {
    let mut cmd = crate::os::open_command();
    if name != FILES {
        let apps = apps(named);
        let app = apps.iter().find(|a| a.name.eq_ignore_ascii_case(name));
        let app = app.ok_or_else(|| format!("{name} isn't installed"))?;
        if cfg!(target_os = "macos") {
            cmd.arg("-a").arg(&app.at);
        } else {
            cmd = std::process::Command::new(&app.at);
        }
    }
    let null = std::process::Stdio::null;
    let mut child = cmd
        .arg(path)
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    // Its end is nobody's news, but somebody has to take note of it.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The web addresses in a text (a space's note), each once.
pub fn links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || "<>\"'`".contains(c)) {
        let Some(at) = word.find("https://").or_else(|| word.find("http://")) else {
            continue;
        };
        // `[text](address)`, and the end of a sentence.
        let mut link = &word[at..];
        if at > 0 && word[..at].ends_with('(') {
            link = link.split(')').next().unwrap_or(link);
        }
        let link = link.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let there = link.split_once("://").is_some_and(|(_, l)| !l.is_empty());
        if there && !out.iter().any(|o| o == link) {
            out.push(link.to_string());
        }
    }
    out
}

/// An address in a menu: without the scheme, not too long.
pub fn short(link: &str) -> String {
    let link = link.split_once("://").map_or(link, |(_, l)| l);
    let link = link.trim_start_matches("www.").trim_end_matches('/');
    match link.char_indices().nth(40) {
        Some((i, _)) => format!("{}…", &link[..i]),
        None => link.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_is_there_and_what_was_named() {
        let d = std::env::temp_dir().join(format!("ring-openin-{}", std::process::id()));
        let (a, b) = (d.join("a"), d.join("b"));
        for app in [a.join("Zed.app"), b.join("Code.app"), b.join("My Tool.app")] {
            std::fs::create_dir_all(app).unwrap();
        }
        let known = [("Zed", "Zed"), ("Editor", "Code"), ("Gone", "Gone")];
        let names = |named: &[&str]| {
            let named: Vec<String> = named.iter().map(|n| n.to_string()).collect();
            let all = found(&named, &known, &[a.clone(), b.clone()], ".app");
            all.iter().map(|a| a.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&[]), ["Zed", "Editor"]);
        // The person's own come first, one that is known only once.
        assert_eq!(
            names(&["My Tool.app", "Code"]),
            ["My Tool", "Editor", "Zed"]
        );
        assert_eq!(
            names(&["", "Nothing", "../b/Code", "Zed"]),
            ["Zed", "Editor"]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_note_has_links() {
        let note = "Spec: https://example.com/a?b=c, talk (http://chat.example/x).\n\
            [board](https://example.com/board) and https://example.com/a?b=c again; https://";
        assert_eq!(
            links(note),
            [
                "https://example.com/a?b=c",
                "http://chat.example/x",
                "https://example.com/board"
            ]
        );
        assert!(links("nothing here, not even ftp://x").is_empty());
        assert_eq!(short("https://www.example.com/"), "example.com");
        assert_eq!(
            short(&format!("https://e.com/{}", "ä".repeat(60)))
                .chars()
                .count(),
            41
        );
    }
}
