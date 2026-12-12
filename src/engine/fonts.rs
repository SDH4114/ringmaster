//! Font families: two bundled (JetBrains Mono, Fira Code) plus any
//! monospace font installed on the Mac, found by its real family name.

use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_FAMILY: &str = "JetBrains Mono";

/// A bundled family: name, regular, bold, italic, bold italic.
type Builtin = (
    &'static str,
    &'static [u8],
    &'static [u8],
    Option<&'static [u8]>,
    Option<&'static [u8]>,
);

/// Bundled fonts (SIL Open Font License 1.1, see assets/fonts/*-OFL.txt;
/// Hack: MIT + Bitstream Vera, Hack-LICENSE.txt). Fira Code has no italic,
/// so its italic is a synthetic slant. JetBrains Mono comes first: it is
/// the default and the interface's reference cell (`reference_cell`).
const BUILTIN: &[Builtin] = &[
    (
        "JetBrains Mono",
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf"),
        include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf"),
        Some(include_bytes!(
            "../../assets/fonts/JetBrainsMono-Italic.ttf"
        )),
        Some(include_bytes!(
            "../../assets/fonts/JetBrainsMono-BoldItalic.ttf"
        )),
    ),
    (
        "Fira Code",
        include_bytes!("../../assets/fonts/FiraCode-Regular.ttf"),
        include_bytes!("../../assets/fonts/FiraCode-Bold.ttf"),
        None,
        None,
    ),
    (
        "Hack",
        include_bytes!("../../assets/fonts/Hack-Regular.ttf"),
        include_bytes!("../../assets/fonts/Hack-Bold.ttf"),
        Some(include_bytes!("../../assets/fonts/Hack-Italic.ttf")),
        Some(include_bytes!("../../assets/fonts/Hack-BoldItalic.ttf")),
    ),
    (
        "IBM Plex Mono",
        include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
        include_bytes!("../../assets/fonts/IBMPlexMono-Bold.ttf"),
        Some(include_bytes!("../../assets/fonts/IBMPlexMono-Italic.ttf")),
        Some(include_bytes!(
            "../../assets/fonts/IBMPlexMono-BoldItalic.ttf"
        )),
    ),
    (
        "Source Code Pro",
        include_bytes!("../../assets/fonts/SourceCodePro-Regular.ttf"),
        include_bytes!("../../assets/fonts/SourceCodePro-Bold.ttf"),
        Some(include_bytes!("../../assets/fonts/SourceCodePro-It.ttf")),
        Some(include_bytes!(
            "../../assets/fonts/SourceCodePro-BoldIt.ttf"
        )),
    ),
];

#[cfg(target_os = "macos")]
const FONT_DIRS: &[&str] = &[
    "/System/Library/Fonts",
    "/System/Library/Fonts/Supplemental",
    "/Library/Fonts",
];
/// Linux keeps fonts in nested folders (truetype/dejavu/...): scanned
/// down to `FONT_DEPTH`.
#[cfg(not(target_os = "macos"))]
const FONT_DIRS: &[&str] = &["/usr/share/fonts", "/usr/local/share/fonts"];
#[cfg(target_os = "macos")]
const FONT_DEPTH: usize = 0;
#[cfg(not(target_os = "macos"))]
const FONT_DEPTH: usize = 4;
/// Large files are CJK/emoji collections, never terminal fonts; skipping
/// them keeps the scan fast.
const MAX_FONT_FILE: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct FontData {
    pub bytes: Vec<u8>,
    /// Face index inside a .ttc collection.
    pub index: u32,
}

pub struct FontFamily {
    pub name: String,
    pub regular: FontData,
    /// A real bold face, if the family has one (otherwise bold is faked).
    pub bold: Option<FontData>,
    /// Real italic faces, if any (otherwise italic is a synthetic slant).
    pub italic: Option<FontData>,
    pub bold_italic: Option<FontData>,
}

struct FaceInfo {
    family: String,
    bold: bool,
    italic: bool,
    monospace: bool,
    weight: u16,
    path: PathBuf,
    index: u32,
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The interface's cell at `px`: JetBrains Mono's advance and line height,
/// whatever the terminal font is, so the sidebar, tab row and menus keep
/// their size when the font family changes (they still follow its size).
/// Returns (width, height, ascent) in pixels.
pub fn reference_cell(px: f32) -> (f32, f32, f32) {
    static RATIOS: std::sync::OnceLock<(f32, f32, f32)> = std::sync::OnceLock::new();
    let (w, h, a) = *RATIOS.get_or_init(|| {
        let face = ttf_parser::Face::parse(BUILTIN[0].1, 0).expect("bundled font");
        let em = face.units_per_em() as f32;
        let advance = face
            .glyph_index('M')
            .and_then(|g| face.glyph_hor_advance(g))
            .unwrap_or(600) as f32;
        let height = (face.ascender() - face.descender() + face.line_gap()) as f32;
        let ascent = face.ascender() as f32 + face.line_gap() as f32 / 2.0;
        (advance / em, height / em, ascent / em)
    });
    (w * px, h * px, a * px)
}

/// A bundled family (or a font file path): its regular and bold bytes, for
/// fonts CoreText doesn't know by name. None for installed families.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn bundled_faces(family: &str) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let family = family.trim();
    let family = family.strip_suffix("(built in)").unwrap_or(family).trim();
    let is_builtin = BUILTIN
        .iter()
        .any(|(n, ..)| normalize(n) == normalize(family));
    if !is_builtin && !family.contains('/') {
        return None;
    }
    let f = resolve(family).ok()?;
    Some((f.regular.bytes, f.bold.map(|b| b.bytes)))
}

/// Resolves `family` (a family name or a path to a font file).
pub fn resolve(family: &str) -> Result<FontFamily, String> {
    // `+list-fonts` marks bundled ones "(built in)"; older Settings wrote
    // that into config.toml.
    let family = family.trim();
    let family = family.strip_suffix("(built in)").unwrap_or(family).trim();
    let family = if family.is_empty() {
        DEFAULT_FAMILY
    } else {
        family
    };

    if family.contains('/') {
        let bytes = fs::read(family).map_err(|e| format!("{family}: {e}"))?;
        return Ok(FontFamily {
            name: family.to_string(),
            regular: FontData { bytes, index: 0 },
            bold: None,
            italic: None,
            bold_italic: None,
        });
    }

    let wanted = normalize(family);
    if let Some((name, regular, bold, italic, bold_italic)) =
        BUILTIN.iter().find(|(n, ..)| normalize(n) == wanted)
    {
        let data = |b: &[u8]| FontData {
            bytes: b.to_vec(),
            index: 0,
        };
        return Ok(FontFamily {
            name: name.to_string(),
            regular: data(regular),
            bold: Some(data(bold)),
            italic: italic.map(data),
            bold_italic: bold_italic.map(data),
        });
    }

    // Files whose name looks related first (fast), then everything.
    let files = font_files();
    let (likely, rest): (Vec<_>, Vec<_>) = files.into_iter().partition(|p| {
        let stem = p
            .file_stem()
            .map(|s| normalize(&s.to_string_lossy()))
            .unwrap_or_default();
        stem.contains(&wanted) || wanted.contains(&stem)
    });
    for group in [likely, rest] {
        let faces: Vec<FaceInfo> = group
            .iter()
            .flat_map(|p| scan_file(p))
            .filter(|f| {
                normalize(&display_name(&f.family)) == wanted || normalize(&f.family) == wanted
            })
            .collect();
        if let Some(found) = pick(&faces) {
            return Ok(found);
        }
    }
    Err(format!(
        "font family `{family}` not found (try `ring +list-fonts`)"
    ))
}

fn pick(faces: &[FaceInfo]) -> Option<FontFamily> {
    let upright = |f: &&FaceInfo| !f.italic;
    // Regular: the non-bold upright face closest to weight 400.
    let regular = faces
        .iter()
        .filter(upright)
        .filter(|f| !f.bold)
        .min_by_key(|f| (f.weight as i32 - 400).abs())
        .or_else(|| faces.iter().find(upright))?;
    let bold = faces
        .iter()
        .filter(upright)
        .filter(|f| f.bold && f.weight >= 600)
        .min_by_key(|f| (f.weight as i32 - 700).abs());
    let italic = faces
        .iter()
        .filter(|f| f.italic && !f.bold)
        .min_by_key(|f| (f.weight as i32 - 400).abs());
    let bold_italic = faces
        .iter()
        .filter(|f| f.italic && f.bold && f.weight >= 600)
        .min_by_key(|f| (f.weight as i32 - 700).abs());
    let load = |f: &FaceInfo| {
        fs::read(&f.path).ok().map(|bytes| FontData {
            bytes,
            index: f.index,
        })
    };
    Some(FontFamily {
        name: display_name(&regular.family),
        regular: load(regular)?,
        bold: bold.and_then(load),
        italic: italic.and_then(load),
        bold_italic: bold_italic.and_then(load),
    })
}

// FONT_DEPTH is 0 on macOS (flat font folders): the depth test is then always false.
#[allow(clippy::absurd_extreme_comparisons)]
fn font_files() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = FONT_DIRS.iter().map(PathBuf::from).collect();
    if let Some(home) = dirs::home_dir() {
        if cfg!(target_os = "macos") {
            dirs.push(home.join("Library/Fonts"));
        } else {
            dirs.push(home.join(".local/share/fonts"));
            dirs.push(home.join(".fonts"));
        }
    }
    let mut files = Vec::new();
    let mut todo: Vec<(PathBuf, usize)> = dirs.into_iter().map(|d| (d, 0)).collect();
    while let Some((dir, depth)) = todo.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if depth < FONT_DEPTH && entry.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push((path, depth + 1));
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let small = entry
                .metadata()
                .map(|m| m.is_file() && m.len() <= MAX_FONT_FILE)
                .unwrap_or(false);
            if small && matches!(ext.as_str(), "ttf" | "otf" | "ttc") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn scan_file(path: &Path) -> Vec<FaceInfo> {
    let Ok(data) = fs::read(path) else {
        return Vec::new();
    };
    let count = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
    (0..count)
        .filter_map(|index| {
            let face = ttf_parser::Face::parse(&data, index).ok()?;
            let name_of = |id: u16| {
                let names: Vec<_> = face
                    .names()
                    .into_iter()
                    .filter(|n| n.name_id == id)
                    .collect();
                names
                    .iter()
                    .filter(|n| n.is_unicode())
                    .find_map(|n| n.to_string())
                    .or_else(|| {
                        // Older Apple fonts (Menlo, Monaco) only have Mac Roman
                        // names, which match ASCII for plain family names.
                        names
                            .iter()
                            .find(|n| n.platform_id == ttf_parser::PlatformId::Macintosh)
                            .map(|n| {
                                n.name
                                    .iter()
                                    .map(|&b| if b < 0x80 { b as char } else { '?' })
                                    .collect()
                            })
                    })
            };
            let family = name_of(ttf_parser::name_id::TYPOGRAPHIC_FAMILY)
                .or_else(|| name_of(ttf_parser::name_id::FAMILY))?;
            Some(FaceInfo {
                family,
                bold: face.is_bold() || face.weight().to_number() >= 600,
                italic: face.is_italic() || face.is_oblique(),
                monospace: face.is_monospaced() || same_advance(&face),
                weight: face.weight().to_number(),
                path: path.to_path_buf(),
                index,
            })
        })
        .collect()
}

/// Some fonts (Monaco) don't set the monospace flag; equal advance widths
/// for narrow and wide letters tell the truth.
fn same_advance(face: &ttf_parser::Face) -> bool {
    let adv = |c: char| face.glyph_index(c).and_then(|g| face.glyph_hor_advance(g));
    matches!((adv('i'), adv('M'), adv('W')), (Some(a), Some(b), Some(c)) if a == b && b == c)
}

/// Family names as people know them, for fonts with odd internal names.
fn display_name(family: &str) -> String {
    match family {
        ".SF NS Mono" | "SF NS Mono" => "SF Mono".to_string(),
        f => f.trim_start_matches('.').to_string(),
    }
}

/// All monospace families: bundled first, then installed ones.
pub fn list_monospace() -> Vec<String> {
    let mut out: Vec<String> = BUILTIN
        .iter()
        .map(|(n, ..)| format!("{n} (built in)"))
        .collect();
    let mut system: Vec<String> = font_files()
        .iter()
        .flat_map(|p| scan_file(p))
        .filter(|f| f.monospace)
        .map(|f| display_name(&f.family))
        .filter(|name| name != "LastResort")
        .collect();
    system.sort();
    system.dedup();
    let builtin: Vec<String> = BUILTIN.iter().map(|(n, ..)| normalize(n)).collect();
    out.extend(
        system
            .into_iter()
            .filter(|n| !builtin.contains(&normalize(n))),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_families_have_bold() {
        for name in [
            "JetBrains Mono",
            "jetbrainsmono",
            "Fira Code",
            "Hack",
            "IBM Plex Mono",
            "Source Code Pro",
        ] {
            let f = resolve(name).unwrap();
            assert!(f.bold.is_some(), "{name}");
            if name != "Fira Code" && name != "jetbrainsmono" {
                assert!(f.italic.is_some() && f.bold_italic.is_some());
            }
            assert!(
                fontdue::Font::from_bytes(f.regular.bytes.as_slice(), Default::default()).is_ok()
            );
        }
    }

    #[test]
    fn built_in_label_still_resolves() {
        // Settings once wrote the `+list-fonts` label into config.toml.
        assert_eq!(resolve("Fira Code (built in)").unwrap().name, "Fira Code");
        assert_eq!(
            resolve(" JetBrains Mono (built in) ").unwrap().name,
            "JetBrains Mono"
        );
    }

    #[test]
    fn empty_means_default() {
        assert_eq!(resolve("").unwrap().name, DEFAULT_FAMILY);
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn linux_font_by_name() {
        // DejaVu is on every desktop distribution (and in the test image).
        let f = resolve("DejaVu Sans Mono").unwrap();
        assert_eq!(f.name, "DejaVu Sans Mono");
        assert!(f.bold.is_some());
        assert!(list_monospace().contains(&"DejaVu Sans Mono".to_string()));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn system_font_by_name() {
        // Menlo ships with every macOS version Ringmaster supports.
        let f = resolve("Menlo").unwrap();
        assert_eq!(f.name, "Menlo");
        assert!(f.bold.is_some(), "Menlo.ttc has a bold face");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn sf_mono_and_monaco() {
        assert_eq!(resolve("SF Mono").unwrap().name, "SF Mono");
        assert_eq!(resolve("Monaco").unwrap().name, "Monaco");
        let list = list_monospace();
        assert!(list.contains(&"Monaco".to_string()), "{list:?}");
        assert!(list.contains(&"SF Mono".to_string()), "{list:?}");
    }

    #[test]
    fn unknown_family_is_an_error() {
        assert!(resolve("No Such Font 123").is_err());
    }
}
