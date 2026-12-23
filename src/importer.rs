//! Settings of another terminal taken over: what stands in Ghostty's or
//! Kitty's files and means something here becomes lines of config.toml, a
//! theme file and keybinds. Looking changes nothing; the plan is shown first.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{self, Config, Theme};
use crate::engine::keybind::Keybinds;

/// No file of settings is longer; a wrong file isn't read whole.
const MAX_BYTES: u64 = 1 << 20;
const MAX_FILES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ghostty,
    Kitty,
}

impl Source {
    pub fn parse(word: &str) -> Option<Source> {
        [Source::Ghostty, Source::Kitty]
            .into_iter()
            .find(|s| s.word() == word)
    }

    pub fn word(self) -> &'static str {
        match self {
            Source::Ghostty => "ghostty",
            Source::Kitty => "kitty",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Ghostty => "Ghostty",
            Source::Kitty => "Kitty",
        }
    }
}

/// Where things are on this computer.
pub struct Here {
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`, else `~/.config`.
    pub config_home: PathBuf,
    pub kitty_dir: Option<PathBuf>,
    /// Folders with the themes Ghostty ships.
    pub themes: Vec<PathBuf>,
    pub has_font: fn(&str) -> bool,
}

impl Here {
    pub fn find() -> Here {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let mut themes: Vec<PathBuf> = Vec::new();
        themes.extend(var("GHOSTTY_RESOURCES_DIR").map(|d| d.join("themes")));
        if cfg!(target_os = "macos") {
            let app = "Applications/Ghostty.app/Contents/Resources/ghostty/themes";
            themes.extend([Path::new("/").join(app), home.join(app)]);
        } else {
            let shares = [
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
                home.join(".local/share"),
                PathBuf::from("/snap/ghostty/current/share"),
            ];
            themes.extend(shares.map(|d| d.join("ghostty/themes")));
        }
        Here {
            config_home: var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            kitty_dir: var("KITTY_CONFIG_DIRECTORY"),
            themes,
            has_font: |name| crate::engine::fonts::resolve(name).is_ok(),
            home,
        }
    }

    fn expand(&self, path: &str, beside: &Path) -> PathBuf {
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => beside.join(path),
        }
    }

    /// Its files that exist, the later ones win.
    fn files(&self, source: Source) -> Vec<PathBuf> {
        let there = |p: &PathBuf| p.is_file();
        match source {
            Source::Ghostty => {
                let mac = "Library/Application Support/com.mitchellh.ghostty";
                let mut dirs = vec![self.config_home.join("ghostty")];
                if cfg!(target_os = "macos") {
                    dirs.push(self.home.join(mac));
                }
                let both = |d: PathBuf| [d.join("config"), d.join("config.ghostty")];
                dirs.into_iter().flat_map(both).filter(there).collect()
            }
            Source::Kitty => {
                let dirs = match &self.kitty_dir {
                    Some(dir) => vec![dir.clone()],
                    None => vec![
                        self.config_home.join("kitty"),
                        self.home.join(".config/kitty"),
                        self.home.join("Library/Preferences/kitty"),
                    ],
                };
                let file = dirs.into_iter().map(|d| d.join("kitty.conf")).find(there);
                file.into_iter().collect()
            }
        }
    }
}

/// What taking over would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// The files that were read.
    pub files: Vec<PathBuf>,
    /// Lines of config.toml: the key, what it is now, what it becomes.
    pub settings: Vec<(&'static str, toml::Value, toml::Value)>,
    /// New files in `themes`: the name and the text.
    pub themes: Vec<(String, String)>,
    /// New lines of `keybinds`.
    pub keybinds: Vec<String>,
    /// Options there is nothing for here, or that couldn't be read.
    pub skipped: Vec<String>,
}

/// What is in the files: options in the order they came, the last one wins.
#[derive(Default)]
struct Read {
    files: Vec<PathBuf>,
    options: Vec<(String, String)>,
    skipped: Vec<String>,
}

impl Read {
    /// `many`: options that may come several times.
    fn put(&mut self, key: &str, value: &str, many: &[&str]) {
        if value.is_empty() || !many.contains(&key) {
            self.options.retain(|(k, _)| k != key);
        }
        if !value.is_empty() {
            self.options.push((key.to_string(), value.to_string()));
        }
    }

    fn skip(&mut self, what: impl Into<String>) {
        let what = what.into();
        if !self.skipped.contains(&what) {
            self.skipped.push(what);
        }
    }
}

fn read_file(path: &Path) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let info = fs::metadata(path).map_err(failed)?;
    if !info.is_file() || info.len() > MAX_BYTES {
        return Err(format!("{}: not a settings file", path.display()));
    }
    let bytes = fs::read(path).map_err(failed)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `key = value`; only a line that starts with `#` is a comment.
fn ghostty_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        // A name alone switches it on.
        let (key, value) = line.split_once('=').unwrap_or((line, "true"));
        let value = value.trim();
        let bare = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        Some((key.trim(), bare.unwrap_or(value)))
    })
}

fn read_ghostty(files: Vec<PathBuf>, here: &Here) -> Result<Read, String> {
    const MANY: &[&str] = &["palette", "font-family", "keybind"];
    let mut read = Read::default();
    let mut seen = HashSet::new();
    // Files named by a file come after it.
    let mut queue: std::collections::VecDeque<(PathBuf, bool)> =
        files.into_iter().map(|f| (f, true)).collect();
    while let Some((path, must)) = queue.pop_front() {
        if seen.len() >= MAX_FILES || !seen.insert(fs::canonicalize(&path).unwrap_or(path.clone()))
        {
            continue;
        }
        let text = match read_file(&path) {
            Ok(text) => text,
            Err(e) if must => return Err(e),
            Err(_) => {
                read.skip(format!("config-file ({} can't be read)", path.display()));
                continue;
            }
        };
        let beside = path.parent().unwrap_or(Path::new("/"));
        for (key, value) in ghostty_lines(&text) {
            match key {
                "config-file" if value.is_empty() => {}
                "config-file" => {
                    let name = value.trim_start_matches('?').trim_matches('"');
                    queue.push_back((here.expand(name, beside), false));
                }
                _ => read.put(key, value, MANY),
            }
        }
        read.files.push(path);
    }
    Ok(read)
}

fn read_kitty(files: Vec<PathBuf>, here: &Here) -> Result<Read, String> {
    fn one(path: &Path, here: &Here, read: &mut Read, seen: &mut HashSet<PathBuf>) {
        let real = fs::canonicalize(path).unwrap_or(path.to_path_buf());
        if seen.len() >= MAX_FILES || !seen.insert(real) {
            return;
        }
        // Kitty passes over a missing file too.
        let Ok(text) = read_file(path) else {
            if path.exists() {
                read.skip(format!("include ({} can't be read)", path.display()));
            }
            return;
        };
        read.files.push(path.to_path_buf());
        // A line that starts with `\` goes on with the one before.
        let mut lines: Vec<String> = Vec::new();
        for line in text.lines().map(str::trim_start) {
            match (line.strip_prefix('\\'), lines.last_mut()) {
                (Some(rest), Some(last)) => last.push_str(rest),
                _ => lines.push(line.to_string()),
            }
        }
        let beside = path.parent().unwrap_or(Path::new("/"));
        for line in &lines {
            let line = line.trim();
            let Some((key, value)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            match key {
                _ if line.starts_with('#') => {}
                "include" => one(&here.expand(value.trim(), beside), here, read, seen),
                // One runs a program, the other reads the environment.
                "globinclude" | "geninclude" | "envinclude" => read.skip(key),
                _ => read.put(key, value.trim(), &["map"]),
            }
        }
    }
    let mut read = Read::default();
    let Some(file) = files.first() else {
        return Ok(read);
    };
    read_file(file)?;
    one(file, here, &mut read, &mut HashSet::new());
    Ok(read)
}

/// Colors by their names in a theme file, and the numbered ones.
#[derive(Clone, Debug, Default, PartialEq)]
struct Colors {
    named: BTreeMap<&'static str, String>,
    palette: BTreeMap<usize, String>,
}

/// `#rrggbb`, however it was written.
fn color(value: &str) -> Option<String> {
    let hex = value.trim().trim_start_matches('#');
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => Some(format!("#{}", hex.to_lowercase())),
        3 => {
            let twice: String = hex.chars().flat_map(|c| [c, c]).collect();
            Some(format!("#{}", twice.to_lowercase()))
        }
        _ => None,
    }
}

impl Colors {
    fn is_empty(&self) -> bool {
        self.named.is_empty() && self.palette.is_empty()
    }

    /// Takes a color option of `source`. None: it isn't one; Some(false):
    /// it is, but no color Ringmaster can read.
    fn take(&mut self, source: Source, key: &str, value: &str) -> Option<bool> {
        let name =
            match (source, key) {
                (_, "background") => "background",
                (_, "foreground") => "foreground",
                (Source::Ghostty, "cursor-color") | (Source::Kitty, "cursor") => "cursor",
                (Source::Ghostty, "cursor-text") | (Source::Kitty, "cursor_text_color") => {
                    "cursor_text"
                }
                (Source::Ghostty, "selection-background")
                | (Source::Kitty, "selection_background") => "selection_background",
                (Source::Ghostty, "selection-foreground")
                | (Source::Kitty, "selection_foreground") => "selection_foreground",
                (Source::Ghostty, "palette") => {
                    let (n, value) = value.split_once('=').unwrap_or(("", value));
                    return Some(self.number(n, value));
                }
                (Source::Kitty, _) => {
                    let n = key.strip_prefix("color")?;
                    n.parse::<usize>().ok()?;
                    return Some(self.number(n, value));
                }
                _ => return None,
            };
        let color = color(value);
        let known = color.is_some();
        self.named.extend(color.map(|c| (name, c)));
        Some(known)
    }

    /// Colors past the first 16 are the same in every terminal: only a
    /// changed one is lost.
    fn number(&mut self, n: &str, value: &str) -> bool {
        match (n.trim().parse::<usize>(), color(value)) {
            (Ok(n), Some(c)) if n < 16 => {
                self.palette.insert(n, c);
                true
            }
            _ => false,
        }
    }

    fn over(mut self, more: &Colors) -> Colors {
        self.named
            .extend(more.named.iter().map(|(k, v)| (*k, v.clone())));
        self.palette
            .extend(more.palette.iter().map(|(k, v)| (*k, v.clone())));
        self
    }

    /// A theme file. What both terminals leave to the text and the
    /// background when it isn't said (cursor, selection) is said here.
    fn file(&self, from: &str) -> String {
        let mut named = self.named.clone();
        let base = (named.get("background"), named.get("foreground"));
        if let (Some(back), Some(text)) = (base.0.cloned(), base.1.cloned()) {
            let line = mix(&back, &text);
            for (name, value) in [
                ("cursor", &text),
                ("cursor_text", &back),
                ("selection_background", &text),
                ("selection_foreground", &back),
                ("split_divider", &line),
            ] {
                named.entry(name).or_insert_with(|| value.clone());
            }
        }
        let mut out = format!("# From {from}.\n");
        for (name, value) in &named {
            out.push_str(&format!("{name} = \"{value}\"\n"));
        }
        if !self.palette.is_empty() {
            let own = Theme::ringmaster().palette;
            let all: Vec<String> = (0..16)
                .map(|n| {
                    let c = self.palette.get(&n).cloned();
                    format!("\"{}\"", c.unwrap_or(format!("#{:06x}", own[n])))
                })
                .collect();
            let (dark, bright) = all.split_at(8);
            out.push_str(&format!(
                "palette = [\n  {},\n  {},\n]\n",
                dark.join(", "),
                bright.join(", ")
            ));
        }
        out
    }
}

/// The line between panes: the background, a little toward the text.
fn mix(back: &str, text: &str) -> String {
    let part = |c: &str, i: usize| u32::from_str_radix(&c[i..i + 2], 16).unwrap_or(0);
    let one = |i| (part(back, i) * 85 + part(text, i) * 15) / 100;
    format!("#{:02x}{:02x}{:02x}", one(1), one(3), one(5))
}

fn text(v: &str) -> toml::Value {
    toml::Value::String(v.to_string())
}

/// A number from `min` to `max`, short: 0.9, not 0.8999999761581421.
fn number(v: &str, min: f64, max: f64) -> Option<toml::Value> {
    let n: f64 = v.trim().parse().ok()?;
    (n >= min && n <= max).then(|| toml::Value::Float((n * 1000.0).round() / 1000.0))
}

fn whole(v: &str, max: i64) -> Option<toml::Value> {
    let n: i64 = v.trim().parse().ok()?;
    (0..=max).contains(&n).then_some(toml::Value::Integer(n))
}

fn yes(v: &str) -> Option<toml::Value> {
    match v.to_lowercase().as_str() {
        "true" | "t" | "1" | "yes" | "y" => Some(toml::Value::Boolean(true)),
        "false" | "f" | "0" | "no" | "n" => Some(toml::Value::Boolean(false)),
        _ => None,
    }
}

/// Space on several sides, one number here: the middle of them.
fn sides(v: &str, split: fn(char) -> bool) -> Option<toml::Value> {
    let all: Option<Vec<f64>> = v
        .split(split)
        .filter(|p| !p.trim().is_empty())
        .map(|p| p.trim().parse().ok())
        .collect();
    let all = all.filter(|a| !a.is_empty())?;
    number(
        &(all.iter().sum::<f64>() / all.len() as f64).to_string(),
        0.0,
        200.0,
    )
}

/// The line of config.toml an option of Ghostty is.
fn ghostty(key: &str, v: &str) -> Option<(&'static str, toml::Value)> {
    let on = |key| yes(v).map(|v| (key, v));
    match key {
        "font-size" => Some(("font_size", number(v, 4.0, 200.0)?)),
        // A bare number is pixels there and points here.
        "adjust-cell-width" if v.ends_with('%') => Some(("adjust_cell_width", text(v))),
        "adjust-cell-height" if v.ends_with('%') => Some(("adjust_cell_height", text(v))),
        "background-opacity" => Some(("background_opacity", number(v, 0.0, 1.0)?)),
        "background-blur" | "background-blur-radius" => Some((
            "background_blur",
            match (yes(v), v.starts_with("macos-glass-")) {
                // Ghostty's `true` is a radius of 20.
                (Some(toml::Value::Boolean(false)), _) => toml::Value::Integer(0),
                (Some(_), _) | (_, true) => toml::Value::Integer(20),
                _ => whole(v, 255)?,
            },
        )),
        "unfocused-split-opacity" => Some(("unfocused_split_opacity", number(v, 0.0, 1.0)?)),
        "split-divider-color" => Some(("split_divider_color", text(&color(v)?))),
        "window-padding-x" => Some(("padding", sides(v, |c| c == ',')?)),
        "cursor-style" => ["block", "bar", "underline"]
            .contains(&v)
            .then(|| ("cursor_style", text(v))),
        "cursor-style-blink" => on("cursor_blink"),
        "mouse-hide-while-typing" => on("mouse_hide_while_typing"),
        "mouse-scroll-multiplier" => Some(("mouse_scroll_multiplier", number(v, 0.01, 100.0)?)),
        // `true` is the selection clipboard there, not the one of ⌘V.
        "copy-on-select" => match v {
            "clipboard" => Some(("copy_on_select", toml::Value::Boolean(true))),
            "false" => Some(("copy_on_select", toml::Value::Boolean(false))),
            _ => None,
        },
        "macos-option-as-alt" => on("option_as_alt"),
        "window-inherit-working-directory" => on("window_inherit_cwd"),
        "window-save-state" => ["default", "never", "always"]
            .contains(&v)
            .then(|| ("window_save_state", text(v))),
        "confirm-close-surface" => match v {
            "always" => Some(("confirm_close", toml::Value::Boolean(true))),
            _ => on("confirm_close"),
        },
        "desktop-notifications" => on("desktop_notifications"),
        "link-url" => on("link_url"),
        _ => None,
    }
}

/// The line of config.toml an option of Kitty is.
fn kitty(key: &str, v: &str) -> Option<(&'static str, toml::Value)> {
    match key {
        "font_size" => Some(("font_size", number(v, 4.0, 200.0)?)),
        "disable_ligatures" => Some(("font_ligatures", toml::Value::Boolean(v != "always"))),
        "background_opacity" => Some(("background_opacity", number(v, 0.0, 1.0)?)),
        "background_blur" => Some(("background_blur", whole(v, 255)?)),
        "inactive_text_alpha" => Some(("unfocused_split_opacity", number(v, 0.0, 1.0)?)),
        "window_padding_width" => Some(("padding", sides(v, char::is_whitespace)?)),
        "cursor_shape" => match v.to_lowercase().as_str() {
            "block" => Some(("cursor_style", text("block"))),
            "beam" => Some(("cursor_style", text("bar"))),
            "underline" => Some(("cursor_style", text("underline"))),
            _ => None,
        },
        // Seconds; 0 is no blinking, less than 0 the system's own pace.
        "cursor_blink_interval" => {
            let n: f64 = v.split_whitespace().next()?.parse().ok()?;
            Some(("cursor_blink", toml::Value::Boolean(n != 0.0)))
        }
        "copy_on_select" => match v {
            "clipboard" => Some(("copy_on_select", toml::Value::Boolean(true))),
            "no" => Some(("copy_on_select", toml::Value::Boolean(false))),
            _ => None,
        },
        "scrollback_lines" => Some(("scrollback_lines", whole(v, 10_000_000)?)),
        "macos_option_as_alt" => match v.to_lowercase().as_str() {
            "both" => Some(("option_as_alt", toml::Value::Boolean(true))),
            "none" => Some(("option_as_alt", toml::Value::Boolean(false))),
            _ => yes(v).map(|v| ("option_as_alt", v)),
        },
        _ => None,
    }
}

/// The family a font option names: Kitty also has `family="Name" style=…`.
fn family(source: Source, v: &str) -> Option<String> {
    let name = match (source, v.split_once("family=")) {
        (Source::Kitty, Some((_, rest))) => match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split(q).next()?,
            _ => rest.split_whitespace().next()?,
        },
        // `postscript_name=` and the like name a face, not a family.
        (Source::Kitty, None) if v.contains('=') || v == "monospace" || v == "auto" => return None,
        _ => v,
    };
    Some(name.trim().to_string()).filter(|n| !n.is_empty())
}

/// The colors of a theme Ghostty would find under `name`.
fn ghostty_theme(name: &str, here: &Here) -> Option<Colors> {
    let own = here.config_home.join("ghostty/themes");
    let files: Vec<PathBuf> = match name.starts_with("~/") || name.starts_with('/') {
        true => vec![here.expand(name, Path::new("/"))],
        false if name.contains('/') || name.starts_with('.') => return None,
        false => std::iter::once(&own)
            .chain(&here.themes)
            .map(|d| d.join(name))
            .collect(),
    };
    let text = read_file(files.iter().find(|f| f.is_file())?).ok()?;
    let mut colors = Colors::default();
    for (key, value) in ghostty_lines(&text) {
        colors.take(Source::Ghostty, key, value);
    }
    (!colors.is_empty()).then_some(colors)
}

/// `light:X,dark:Y`, or one name for both.
fn theme_names(value: &str) -> Option<(String, Option<String>)> {
    if !value.contains([',', ':']) {
        return Some((value.trim().to_string(), None));
    }
    let side = |which: &str| {
        value.split(',').find_map(|part| {
            let (side, name) = part.split_once(':')?;
            (side.trim() == which).then(|| name.trim().trim_matches('"').to_string())
        })
    };
    Some((side("light")?, Some(side("dark")?)))
}

/// A name that can stand in `theme` and as a file.
fn slug(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// The built-in theme with exactly these colors.
fn built_in(file: &str) -> Option<&'static str> {
    let theme = config::theme_from(file).ok()?;
    config::BUILTIN_THEMES.iter().copied().find(|name| {
        Theme::builtin(name).is_some_and(|t| {
            (t.background, t.foreground, t.palette)
                == (theme.background, theme.foreground, theme.palette)
        })
    })
}

impl Plan {
    /// The theme for `colors` in `dir`: a built-in one, or a file named
    /// `name` that never takes the place of another.
    fn theme(&mut self, name: &str, colors: &Colors, source: Source, dir: &Path) -> String {
        let file = colors.file(source.name());
        if let Some(name) = built_in(&file) {
            return name.to_string();
        }
        let ours = config::BUILTIN_THEMES.contains(&name) || name.is_empty();
        let first = match ours {
            true => format!("{name}-{}", source.word())
                .trim_matches('-')
                .to_string(),
            false => name.to_string(),
        };
        let mut n = 1;
        loop {
            let name = match n {
                1 => first.clone(),
                n => format!("{first}-{n}"),
            };
            let planned = self.themes.iter().find(|(t, _)| *t == name);
            let there = fs::read_to_string(theme_path(dir, &name)).ok();
            match (planned.map(|(_, text)| text).or(there.as_ref()), planned) {
                (Some(text), _) if *text == file => return name,
                (Some(_), _) => n += 1,
                (None, _) => {
                    self.themes.push((name.clone(), file));
                    return name;
                }
            }
        }
    }
}

fn theme_path(dir: &Path, name: &str) -> PathBuf {
    dir.join("themes").join(format!("{name}.toml"))
}

/// The same setting: 14 and 14.0 are.
fn same(a: &toml::Value, b: &toml::Value) -> bool {
    let n = |v: &toml::Value| v.as_float().or(v.as_integer().map(|i| i as f64));
    match (n(a), n(b)) {
        (Some(a), Some(b)) => (a - b).abs() < 1e-6,
        _ => a == b,
    }
}

/// What `source` has that Ringmaster's settings in `dir` don't. None: there
/// are no files of it.
pub fn look(source: Source, here: &Here, dir: &Path) -> Result<Option<Plan>, String> {
    let files = here.files(source);
    if files.is_empty() {
        return Ok(None);
    }
    let read = match source {
        Source::Ghostty => read_ghostty(files, here)?,
        Source::Kitty => read_kitty(files, here)?,
    };
    let mut plan = Plan {
        files: read.files,
        skipped: read.skipped,
        ..Plan::default()
    };
    let mut found: Vec<(&'static str, toml::Value)> = Vec::new();
    let mut colors = Colors::default();
    let mut theme = None;
    let mut skipped: Vec<String> = Vec::new();
    let has = |key: &str| read.options.iter().find(|(k, _)| k == key);
    for (key, value) in &read.options {
        let known = match key.as_str() {
            "font-family" | "font_family" => {
                // Those after the first are only for signs it doesn't have.
                if has(key).is_some_and(|(_, first)| first != value) {
                    continue;
                }
                let Some(name) = family(source, value) else {
                    skipped.push(key.clone());
                    continue;
                };
                if !(here.has_font)(&name) {
                    skipped.push(format!("{key} ({name} isn't installed)"));
                    continue;
                }
                found.push(("font_family", text(&name)));
                true
            }
            "theme" if source == Source::Ghostty => {
                theme = Some(value.clone());
                true
            }
            "keybind" if source == Source::Ghostty => {
                // It would take Ringmaster's own keys away too.
                let fits = value != "clear"
                    && Keybinds::with_defaults()
                        .apply(&format!("keybind = {value}"))
                        .is_empty();
                if fits {
                    plan.keybinds.push(format!("keybind = {value}"));
                } else {
                    skipped.push(format!("keybind {value}"));
                }
                true
            }
            "window-padding-y" if source == Source::Ghostty => match has("window-padding-x") {
                Some((_, x)) if x == value => true,
                Some(_) => {
                    skipped.push("window-padding-y (one padding for all sides here)".into());
                    true
                }
                None => match ghostty("window-padding-x", value) {
                    Some(line) => {
                        found.push(line);
                        true
                    }
                    None => false,
                },
            },
            _ => match colors.take(source, key, value) {
                Some(taken) => taken,
                None => {
                    let line = match source {
                        Source::Ghostty => ghostty(key, value),
                        Source::Kitty => kitty(key, value),
                    };
                    let taken = line.is_some();
                    found.extend(line);
                    taken
                }
            },
        };
        if !known {
            skipped.push(key.clone());
        }
    }

    let names = theme.as_deref().map(theme_names);
    let sides = match &names {
        Some(Some((light, Some(dark)))) => vec![("light", light.clone()), ("dark", dark.clone())],
        Some(Some((one, None))) => vec![("", one.clone())],
        Some(None) => {
            skipped.push("theme".into());
            Vec::new()
        }
        None => Vec::new(),
    };
    let mut chosen: Vec<(&str, String)> = Vec::new();
    for (side, name) in &sides {
        match ghostty_theme(name, here) {
            // Colors said beside the theme make it one of the person's own.
            Some(base) if !colors.is_empty() => {
                let own = [source.word(), side].join("-");
                let mixed = base.over(&colors);
                let name = plan.theme(own.trim_end_matches('-'), &mixed, source, dir);
                chosen.push((side, name));
            }
            Some(base) => chosen.push((side, plan.theme(&slug(name), &base, source, dir))),
            None => match config::BUILTIN_THEMES.contains(&slug(name).as_str()) {
                true => chosen.push((side, slug(name))),
                false => skipped.push(format!("theme ({name} wasn't found)")),
            },
        }
    }
    if sides.is_empty() && !colors.is_empty() {
        chosen.push(("", plan.theme(source.word(), &colors, source, dir)));
    }
    match &chosen[..] {
        [] => {}
        [("", one)] => {
            found.push(("theme", text(one)));
            // One theme means that one, by day and by night.
            if config::has_two_sides(one) {
                found.push(("theme_follow_system", toml::Value::Boolean(false)));
            }
        }
        all => {
            let both: Vec<String> = all.iter().map(|(s, n)| format!("{s}:{n}")).collect();
            found.push(("theme", text(&both.join(","))));
        }
    }

    // Only what is different from now.
    let mine = fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
    let mine: toml::Table = toml::from_str(&mine).map_err(|e| format!("config.toml: {e}"))?;
    let shipped: toml::Table = toml::from_str(config::DEFAULT_CONFIG).unwrap_or_default();
    for (key, new) in found {
        let now = mine.get(key).or(shipped.get(key));
        let now = now.cloned().unwrap_or(text(""));
        if !same(&now, &new) {
            plan.settings.push((key, now, new));
        }
    }
    let keys = fs::read_to_string(dir.join("keybinds")).unwrap_or_default();
    let squeeze = |line: &str| line.split_whitespace().collect::<String>();
    let have: HashSet<String> = keys.lines().map(squeeze).collect();
    plan.keybinds.retain(|line| !have.contains(&squeeze(line)));
    for what in skipped {
        if !plan.skipped.contains(&what) {
            plan.skipped.push(what);
        }
    }
    Ok(Some(plan))
}

/// At most `n` of them, then how many more.
fn some(all: &[String], n: usize) -> String {
    let shown = all[..all.len().min(n)].join(", ");
    match all.len().saturating_sub(n) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.keybinds.is_empty()
    }

    /// What will change, for the question before it does.
    pub fn text(&self) -> String {
        let shown = |v: &toml::Value| match v {
            toml::Value::String(s) if s.is_empty() => "not set".to_string(),
            toml::Value::String(s) => s.clone(),
            toml::Value::Float(n) => n.to_string(),
            v => v.to_string(),
        };
        let mut lines: Vec<String> = self
            .settings
            .iter()
            .map(|(key, now, new)| format!("{key}: {} → {}", shown(now), shown(new)))
            .collect();
        if !self.keybinds.is_empty() {
            let keys: Vec<String> = self
                .keybinds
                .iter()
                .map(|k| k.trim_start_matches("keybind = ").to_string())
                .collect();
            lines.push(format!("Shortcuts: {}", some(&keys, 6)));
        }
        if !self.themes.is_empty() {
            let names: Vec<String> = self.themes.iter().map(|(n, _)| n.clone()).collect();
            lines.push(format!("New theme: {}", some(&names, 2)));
        }
        if !self.skipped.is_empty() {
            lines.push(format!("\nStays behind: {}", some(&self.skipped, 8)));
        }
        lines.join("\n")
    }

    /// Writes it into the settings in `dir`. Themes first, so config.toml
    /// never names one that isn't there.
    pub fn apply(&self, source: Source, dir: &Path) -> Result<(), String> {
        let config = dir.join("config.toml");
        let read = |path: &Path| match fs::read_to_string(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", path.display()))
            }
            text => Ok(text.unwrap_or_default()),
        };
        let mut text = read(&config)?;
        for (key, _, new) in &self.settings {
            text = crate::settings::upsert(&text, key, &new.to_string());
        }
        toml::from_str::<Config>(&text).map_err(|e| format!("config.toml: {e}"))?;
        let keybinds = dir.join("keybinds");
        let mut keys = read(&keybinds)?;
        for (name, text) in &self.themes {
            let path = theme_path(dir, name);
            fs::create_dir_all(dir.join("themes")).map_err(|e| e.to_string())?;
            config::replace(&path, text)?;
        }
        if !self.keybinds.is_empty() {
            if !keys.is_empty() && !keys.ends_with('\n') {
                keys.push('\n');
            }
            keys.push_str(&format!("\n# From {}\n", source.name()));
            keys.push_str(&self.keybinds.join("\n"));
            keys.push('\n');
            config::replace(&keybinds, &keys)?;
        }
        match self.settings.is_empty() {
            true => Ok(()),
            false => config::replace(&config, &text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Room(PathBuf);

    impl Room {
        fn new(name: &str) -> Room {
            let dir =
                std::env::temp_dir().join(format!("ring-import-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("mine")).unwrap();
            Room(dir)
        }

        fn put(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn mine(&self) -> PathBuf {
            self.0.join("mine")
        }

        fn look(&self, source: Source) -> Plan {
            let here = Here {
                home: self.0.join("home"),
                config_home: self.0.join("home/.config"),
                kitty_dir: None,
                themes: vec![self.0.join("app/themes")],
                has_font: |name| name != "Missing Mono",
            };
            look(source, &here, &self.mine()).unwrap().unwrap()
        }
    }

    impl Drop for Room {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn becomes(plan: &Plan) -> Vec<String> {
        let line = |(k, _, v): &(&str, toml::Value, toml::Value)| format!("{k} = {v}");
        plan.settings.iter().map(line).collect()
    }

    #[test]
    fn nothing_to_read_is_no_plan() {
        let room = Room::new("none");
        let here = Here {
            home: room.0.clone(),
            config_home: room.0.join(".config"),
            kitty_dir: None,
            themes: Vec::new(),
            has_font: |_| true,
        };
        assert_eq!(look(Source::Ghostty, &here, &room.mine()), Ok(None));
        assert_eq!(look(Source::Kitty, &here, &room.mine()), Ok(None));
    }

    #[test]
    fn ghostty_options_become_ours() {
        let room = Room::new("ghostty");
        room.put(
            "home/.config/ghostty/config",
            "# a comment\nfont-family = \"\"\nfont-family = \"Fira Code\"\nfont-family = Symbols\n\
             font-size = 15\nbackground-opacity=0.9\nbackground-blur\nwindow-padding-x = 4,8\n\
             window-padding-y = 2\ncursor-style = bar\ncursor-style = block_hollow\n\
             macos-option-as-alt = left\nmouse-hide-while-typing = true\ncopy-on-select = clipboard\n\
             scrollback-limit = 100000\nconfig-file = more\nconfig-file = ?gone\n\
             keybind = ctrl+shift+u=new_tab\nkeybind = clear\nkeybind = super+u=no_such_thing\n",
        );
        // A file it names comes after it.
        room.put("home/.config/ghostty/more", "font-size = 16\n");
        room.put("mine/config.toml", "padding = 6\ncursor_blink = false\n");
        let plan = room.look(Source::Ghostty);
        assert_eq!(
            becomes(&plan),
            [
                "font_family = \"Fira Code\"",
                "mouse_hide_while_typing = true",
                "copy_on_select = true",
                "font_size = 16.0",
            ],
            "0.9, a blur of 20 and a padding of 6 are the same already"
        );
        assert_eq!(plan.keybinds, ["keybind = ctrl+shift+u=new_tab"]);
        let skipped = plan.skipped.join("\n");
        for what in [
            "window-padding-y (one",
            "cursor-style",
            "macos-option-as-alt",
            "scrollback-limit",
            "keybind clear",
            "keybind super+u=no_such_thing",
            "gone can't be read",
        ] {
            assert!(skipped.contains(what), "{what} in {skipped}");
        }
        assert_eq!(plan.files.len(), 2);

        plan.apply(Source::Ghostty, &room.mine()).unwrap();
        let user = config::UserLayer::load_from(&room.mine());
        assert_eq!(user.config.font_family, "Fira Code");
        assert_eq!(user.config.font_size, 16.0);
        assert!(user.config.copy_on_select && !user.config.cursor_blink);
        let keys = fs::read_to_string(room.mine().join("keybinds")).unwrap();
        assert!(keys.contains("# From Ghostty\nkeybind = ctrl+shift+u=new_tab\n"));
        // Taking it over twice changes nothing.
        assert!(room.look(Source::Ghostty).is_empty());
    }

    #[test]
    fn a_font_that_is_not_here_stays_behind() {
        let room = Room::new("font");
        room.put(
            "home/.config/ghostty/config",
            "font-family = Missing Mono\n",
        );
        let plan = room.look(Source::Ghostty);
        assert!(plan.is_empty());
        assert_eq!(plan.skipped, ["font-family (Missing Mono isn't installed)"]);
    }

    fn theme_file(back: &str, text: &str) -> String {
        let palette: String = (0..16)
            .map(|n| format!("palette = {n}=#0000{n:02x}\n"))
            .collect();
        format!("{palette}background = {back}\nforeground = {text}\n")
    }

    #[test]
    fn themes_come_along_and_never_over_another_file() {
        let room = Room::new("theme");
        room.put("app/themes/Night Sky", &theme_file("#102030", "#ffffff"));
        room.put("app/themes/Day", &theme_file("#fafafa", "#111111"));
        room.put(
            "home/.config/ghostty/config",
            "theme = light:Day,dark:Night Sky\n",
        );
        room.put("mine/themes/day.toml", "background = \"#ffffff\"\n");
        let plan = room.look(Source::Ghostty);
        assert_eq!(becomes(&plan), ["theme = \"light:day-2,dark:night-sky\""]);
        plan.apply(Source::Ghostty, &room.mine()).unwrap();
        let own = fs::read_to_string(room.mine().join("themes/day.toml")).unwrap();
        assert_eq!(own, "background = \"#ffffff\"\n");
        let night = config::load_theme(&room.mine(), "night-sky").unwrap();
        assert_eq!((night.background, night.palette[15]), (0x102030, 0x00000f));
        assert_eq!((night.cursor, night.cursor_text), (0xffffff, 0x102030));
        assert_eq!(night.selection_background, 0xffffff);
        assert_eq!(night.split_divider, 0x33414f);
        assert_eq!(night.accent, None, "the computer's own accent");
        assert!(room.look(Source::Ghostty).is_empty());

        // A color of the person's own over a theme.
        room.put(
            "home/.config/ghostty/config",
            "theme = Night Sky\nbackground = 000000\npalette = 1=#f00\n",
        );
        let plan = room.look(Source::Ghostty);
        assert_eq!(becomes(&plan), ["theme = \"ghostty\""]);
        assert!(plan.themes[0].1.contains("background = \"#000000\""));
        assert!(
            plan.themes[0]
                .1
                .contains("\"#000000\", \"#ff0000\", \"#000002\"")
        );

        room.put("home/.config/ghostty/config", "theme = Nowhere\n");
        let plan = room.look(Source::Ghostty);
        assert!(plan.is_empty());
        assert_eq!(plan.skipped, ["theme (Nowhere wasn't found)"]);
    }

    #[test]
    fn a_theme_we_have_is_used_by_its_name() {
        let room = Room::new("ours");
        let ours = Theme::builtin("gruvbox-light").unwrap();
        let palette: String = (0..16)
            .map(|n| format!("palette = {n}=#{:06x}\n", ours.palette[n]))
            .collect();
        let file = format!(
            "{palette}background = #{:06x}\nforeground = #{:06x}\n",
            ours.background, ours.foreground
        );
        room.put("app/themes/Gruvbox Light", &file);
        room.put("home/.config/ghostty/config", "theme = Gruvbox Light\n");
        let plan = room.look(Source::Ghostty);
        assert!(plan.themes.is_empty());
        assert_eq!(
            becomes(&plan),
            ["theme = \"gruvbox-light\"", "theme_follow_system = false"],
            "one theme stays in Dark Mode too"
        );
        // Without Ghostty's themes the name is enough.
        room.put("home/.config/ghostty/config", "theme = Dracula\n");
        assert_eq!(
            becomes(&room.look(Source::Ghostty)),
            ["theme = \"dracula\""]
        );
    }

    #[test]
    fn kitty_options_become_ours() {
        let room = Room::new("kitty");
        room.put(
            "home/.config/kitty/kitty.conf",
            "font_family family=\"Fira Code\" style=Light\nfont_size 13.5\n\
             cursor_shape beam\ncursor_blink_interval 0\nwindow_padding_width 2 6\n\
             scrollback_lines 5000\nmacos_option_as_alt both\ncopy_on_select yes\n\
             map ctrl+a new_tab\nmap ctrl+b new_window\ngeninclude run.py\n\
             include current-theme.conf\ninclude gone.conf\nbackground_opacity\n\\ 0.5\n",
        );
        room.put(
            "home/.config/kitty/current-theme.conf",
            "# a theme\nbackground #101010\nforeground #eeeeee\ncolor1 #ff0000\ncolor200 #123456\n\
             include kitty.conf\n",
        );
        let plan = room.look(Source::Kitty);
        assert_eq!(
            becomes(&plan),
            [
                "font_family = \"Fira Code\"",
                "font_size = 13.5",
                "cursor_style = \"bar\"",
                "cursor_blink = false",
                "padding = 4.0",
                "scrollback_lines = 5000",
                "option_as_alt = true",
                "background_opacity = 0.5",
                "theme = \"kitty\"",
            ]
        );
        assert_eq!(
            plan.skipped,
            ["geninclude", "copy_on_select", "map", "color200"]
        );
        plan.apply(Source::Kitty, &room.mine()).unwrap();
        let theme = config::load_theme(&room.mine(), "kitty").unwrap();
        assert_eq!((theme.background, theme.palette[1]), (0x101010, 0xff0000));
        assert_eq!(theme.palette[2], Theme::ringmaster().palette[2]);
        assert!(room.look(Source::Kitty).is_empty());
    }

    #[test]
    fn the_question_names_what_changes() {
        let mut plan = Plan {
            settings: vec![
                ("font_family", text("Hack"), text("Fira Code")),
                (
                    "padding",
                    toml::Value::Integer(10),
                    toml::Value::Float(12.0),
                ),
            ],
            keybinds: (0..8)
                .map(|n| format!("keybind = super+{n}=undo"))
                .collect(),
            ..Plan::default()
        };
        plan.skipped = vec!["command".into()];
        let shown = plan.text();
        assert!(shown.starts_with(
            "font_family: Hack → Fira Code\npadding: 10 → 12\nShortcuts: super+0=undo, "
        ));
        assert!(shown.contains("super+5=undo and 2 more"));
        assert!(shown.ends_with("\n\nStays behind: command"));
    }

    #[test]
    fn a_broken_config_of_ours_is_left_alone() {
        let room = Room::new("broken");
        room.put("mine/config.toml", "font_size = \n");
        room.put("home/.config/ghostty/config", "font-size = 20\n");
        let here = Here {
            home: room.0.join("home"),
            config_home: room.0.join("home/.config"),
            kitty_dir: None,
            themes: Vec::new(),
            has_font: |_| true,
        };
        let failed = look(Source::Ghostty, &here, &room.mine()).unwrap_err();
        assert!(failed.starts_with("config.toml:"), "{failed}");
    }
}
