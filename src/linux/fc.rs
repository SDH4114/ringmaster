//! Finding fonts on Linux: fontconfig's `fc-match` (on every desktop
//! distribution) answers which file has a family or a character, the way
//! CoreText's cascade does on macOS. Answers and file contents are cached:
//! a character asked once is never asked again.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

/// A font file and the face index inside it (.ttc collections).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub path: PathBuf,
    pub index: u32,
}

/// Common places when there is no fontconfig (a minimal container).
const KNOWN: &[(&str, &[&str])] = &[
    (
        "sans-serif",
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        ],
    ),
    (
        "emoji",
        &[
            "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
            "/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf",
        ],
    ),
];

fn has_fc_match() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        Command::new("fc-match")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    })
}

/// `fc-match` for a pattern ("sans-serif", "Noto Color Emoji",
/// ":charset=2713"): the best file, or None.
fn fc_match(pattern: &str) -> Option<Face> {
    if !has_fc_match() {
        return None;
    }
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\t%{index}"])
        .arg(pattern)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (file, index) = text.split_once('\t').unwrap_or((&text, "0"));
    let path = PathBuf::from(file.trim());
    path.is_file().then(|| Face {
        path,
        index: index.trim().parse().unwrap_or(0),
    })
}

/// The file fontconfig picks for a family or generic name, cached.
pub fn family(name: &str) -> Option<Face> {
    static CACHE: Mutex<Option<HashMap<String, Option<Face>>>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(name) {
        return hit.clone();
    }
    let found = fc_match(name).or_else(|| {
        KNOWN
            .iter()
            .filter(|(n, _)| *n == name)
            .flat_map(|(_, paths)| paths.iter())
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .map(|path| Face { path, index: 0 })
    });
    cache.insert(name.to_string(), found.clone());
    found
}

/// A file with a glyph for `c` (fontconfig's coverage), cached; None when
/// no installed font has it.
pub fn for_char(c: char) -> Option<Face> {
    static CACHE: Mutex<Option<HashMap<char, Option<Face>>>> = Mutex::new(None);
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.as_ref().and_then(|c2| c2.get(&c)) {
            return hit.clone();
        }
    }
    let found = fc_match(&format!(":charset={:x}", c as u32))
        .filter(|f| bytes(f).is_some_and(|b| has_glyph(&b, f.index, c)));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .get_or_insert_with(HashMap::new)
        .insert(c, found.clone());
    found
}

fn has_glyph(bytes: &[u8], index: u32, c: char) -> bool {
    ttf_parser::Face::parse(bytes, index)
        .ok()
        .and_then(|f| f.glyph_index(c))
        .is_some_and(|g| g.0 != 0)
}

/// A font file's bytes, read once.
pub fn bytes(face: &Face) -> Option<Arc<Vec<u8>>> {
    type Files = HashMap<PathBuf, Option<Arc<Vec<u8>>>>;
    static FILES: Mutex<Option<Files>> = Mutex::new(None);
    let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let files = files.get_or_insert_with(HashMap::new);
    files
        .entry(face.path.clone())
        .or_insert_with(|| std::fs::read(&face.path).ok().map(Arc::new))
        .clone()
}

thread_local! {
    /// Parsed fontdue fonts by file and face (parsing keeps every outline).
    static PARSED: std::cell::RefCell<HashMap<Face, Option<std::rc::Rc<fontdue::Font>>>> =
        std::cell::RefCell::new(HashMap::new());
}

/// The face parsed for rasterizing, cached per thread.
pub fn fontdue(face: &Face) -> Option<std::rc::Rc<fontdue::Font>> {
    if let Some(hit) = PARSED.with(|p| p.borrow().get(face).cloned()) {
        return hit;
    }
    let font = bytes(face).and_then(|b| {
        fontdue::Font::from_bytes(
            b.as_slice(),
            fontdue::FontSettings {
                collection_index: face.index,
                ..fontdue::FontSettings::default()
            },
        )
        .ok()
        .map(std::rc::Rc::new)
    });
    PARSED.with(|p| p.borrow_mut().insert(face.clone(), font.clone()));
    font
}
