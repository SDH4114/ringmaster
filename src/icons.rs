//! Logos of coding agents (harnesses) and model makers, shown on agent
//! cards, tabs, pane headers, toasts, lists and the "+" menu. The PNGs in assets/agents
//! come from LobeHub icons (MIT; see assets/agents/LICENSE-LobeHub.txt),
//! made by scripts/make_agent_icons.sh. The brands are their owners'
//! trademarks; Ringmaster only uses them to name the program that runs.

use std::sync::OnceLock;

pub struct Icon {
    pub id: &'static str,
    /// Monochrome marks are drawn in the text color; others keep theirs.
    pub mono: bool,
    /// Lowercase names that pick it: commands, agent app names, models.
    keys: &'static [&'static str],
    png: &'static [u8],
}

macro_rules! icon {
    ($id:literal, $mono:expr, [$($k:literal),*]) => {
        Icon {
            id: $id,
            mono: $mono,
            keys: &[$($k),*],
            png: include_bytes!(concat!("../assets/agents/", $id, ".png")),
        }
    };
}

/// Agents first: a name that is both (claude) picks the agent.
pub static ICONS: &[Icon] = &[
    icon!(
        "claude-code",
        false,
        ["claude", "claude-code", "claudecode"]
    ),
    icon!("codex", false, ["codex"]),
    icon!("opencode", true, ["opencode"]),
    icon!("cursor", true, ["cursor-agent", "cursor"]),
    icon!("pi", true, ["pi"]),
    icon!("gemini-cli", false, ["gemini-cli", "gemini"]),
    icon!("copilot", true, ["copilot", "github-copilot"]),
    icon!("amp", false, ["amp"]),
    icon!("goose", true, ["goose"]),
    icon!("grok", true, ["grok", "grok-build"]),
    icon!("kimi", false, ["kimi", "kimi-code"]),
    icon!("qwen", false, ["qwen", "qwen-code"]),
    icon!("kiro", false, ["kiro", "kiro-cli"]),
    icon!("qoder", false, ["qoder", "qodercli"]),
    icon!("antigravity", false, ["antigravity", "agy"]),
    icon!("hermes", true, ["hermes"]),
    icon!("cline", true, ["cline"]),
    icon!("roo", true, ["roo", "roocode", "roo-code"]),
    icon!("windsurf", true, ["windsurf"]),
    icon!("trae", false, ["trae"]),
    // Model makers (a model name like gpt-5 or deepseek-v3 picks these).
    icon!("claude", false, ["anthropic", "opus", "sonnet", "haiku"]),
    icon!("openai", true, ["openai", "gpt", "chatgpt", "o3", "o4"]),
    icon!("gemini", false, ["google"]),
    icon!("deepseek", false, ["deepseek"]),
    icon!("mistral", false, ["mistral", "devstral", "codestral"]),
    icon!("ollama", true, ["ollama"]),
    icon!("xai", true, ["xai"]),
    icon!("meta", false, ["meta", "llama"]),
    icon!("minimax", false, ["minimax"]),
    icon!("zhipu", false, ["zhipu", "glm"]),
];

/// The icon for a program, agent or model name: a word of it (split at
/// anything not a letter or digit) equals one of an icon's keys, or the
/// whole lowercase name does.
pub fn find(name: &str) -> Option<&'static Icon> {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    // A path's last part: /usr/local/bin/claude -> claude.
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    if let Some(i) = ICONS.iter().find(|i| i.keys.contains(&base)) {
        return Some(i);
    }
    let words: Vec<&str> = base
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    ICONS
        .iter()
        .find(|i| i.keys.iter().any(|k| words.contains(k)))
}

#[cfg(test)]
pub fn by_id(id: &str) -> Option<&'static Icon> {
    ICONS.iter().find(|i| i.id == id)
}

/// RGBA pixels (straight alpha), `size`×`size`.
pub struct Pixels {
    pub size: usize,
    pub rgba: Vec<[u8; 4]>,
}

impl Icon {
    /// The decoded image (once per icon).
    pub fn pixels(&self) -> Option<&'static Pixels> {
        static CACHE: OnceLock<Vec<Option<Pixels>>> = OnceLock::new();
        let all = CACHE.get_or_init(|| ICONS.iter().map(|i| decode(i.png)).collect());
        let i = ICONS.iter().position(|i| i.id == self.id)?;
        all[i].as_ref()
    }
}

fn decode(bytes: &[u8]) -> Option<Pixels> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.width != info.height || info.color_type != png::ColorType::Rgba {
        return None;
    }
    let rgba = buf[..info.buffer_size()]
        .chunks_exact(4)
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect();
    Some(Pixels {
        size: info.width as usize,
        rgba,
    })
}

/// The average of the source pixels under target pixel (x, y) when the
/// image is drawn `size` wide (alpha-weighted color).
fn sample(px: &Pixels, x: usize, y: usize, size: usize) -> [u8; 4] {
    let s = px.size;
    let (x0, x1) = (x * s / size, ((x + 1) * s).div_ceil(size).min(s));
    let (y0, y1) = (y * s / size, ((y + 1) * s).div_ceil(size).min(s));
    let (mut r, mut g, mut b, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
    for sy in y0..y1.max(y0 + 1) {
        for sx in x0..x1.max(x0 + 1) {
            let [pr, pg, pb, pa] = px.rgba[sy.min(s - 1) * s + sx.min(s - 1)];
            let pa = pa as u32;
            r += pr as u32 * pa;
            g += pg as u32 * pa;
            b += pb as u32 * pa;
            a += pa;
            n += 1;
        }
    }
    if a == 0 {
        return [0, 0, 0, 0];
    }
    [(r / a) as u8, (g / a) as u8, (b / a) as u8, (a / n) as u8]
}

/// Draws `icon` `size` px square at (x, y) into a 0x00RRGGBB buffer of
/// width `w`, clipped to it; mono icons in `tint`.
pub fn draw(buf: &mut [u32], w: usize, x: usize, y: usize, size: usize, icon: &Icon, tint: u32) {
    let Some(px) = icon.pixels() else { return };
    let h = buf.len() / w.max(1);
    for ty in 0..size {
        for tx in 0..size {
            let (dx, dy) = (x + tx, y + ty);
            if dx >= w || dy >= h {
                continue;
            }
            let [r, g, b, a] = sample(px, tx, ty, size);
            if a == 0 {
                continue;
            }
            let top = if icon.mono {
                tint & 0xffffff
            } else {
                (r as u32) << 16 | (g as u32) << 8 | b as u32
            };
            let i = dy * w + dx;
            buf[i] = crate::engine::render::blend(buf[i], top, a);
        }
    }
}

/// `icon` drawn `size` px square as a premultiplied picture (mono marks
/// in `tint`), for the GPU; made once per icon, size and tint.
pub fn pic(icon: &Icon, size: usize, tint: u32) -> Option<std::rc::Rc<crate::engine::scene::Pic>> {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    type Key = (&'static str, usize, u32);
    thread_local! {
        static CACHE: RefCell<HashMap<Key, Rc<crate::engine::scene::Pic>>> =
            RefCell::new(HashMap::new());
    }
    let px = icon.pixels()?;
    let tint = if icon.mono { tint & 0xffffff } else { 0 };
    let key = (icon.id, size, tint);
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(hit);
    }
    let mut data = vec![0u32; size * size];
    for ty in 0..size {
        for tx in 0..size {
            let [r, g, b, a] = sample(px, tx, ty, size);
            if a == 0 {
                continue;
            }
            let rgb = if icon.mono {
                tint
            } else {
                (r as u32) << 16 | (g as u32) << 8 | b as u32
            };
            let a32 = a as u32;
            let pre = |shift: u32| (((rgb >> shift) & 0xff) * a32 / 255) << shift;
            data[ty * size + tx] = a32 << 24 | pre(16) | pre(8) | pre(0);
        }
    }
    let pic = crate::engine::scene::Pic::new(size, size, data);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 256 {
            c.clear();
        }
        c.insert(key, pic.clone());
    });
    Some(pic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_decodes() {
        for i in ICONS {
            let px = i
                .pixels()
                .unwrap_or_else(|| panic!("{} doesn't decode", i.id));
            assert_eq!(px.size, 64, "{}", i.id);
            assert!(px.rgba.iter().any(|p| p[3] > 0), "{} is empty", i.id);
        }
    }

    #[test]
    fn names_pick_icons() {
        let id = |n: &str| find(n).map(|i| i.id);
        assert_eq!(id("claude"), Some("claude-code"));
        assert_eq!(id("/Users/me/.local/bin/claude"), Some("claude-code"));
        assert_eq!(id("Codex"), Some("codex"));
        assert_eq!(id("cursor-agent"), Some("cursor"));
        assert_eq!(id("gpt-5"), Some("openai"));
        assert_eq!(id("claude-opus-4"), Some("claude-code"), "agent first");
        assert_eq!(id("opus"), Some("claude"));
        assert_eq!(id("deepseek-v3"), Some("deepseek"));
        assert_eq!(id("zsh"), None);
        assert_eq!(id("pip"), None, "a word must match whole");
        assert_eq!(id(""), None);
    }

    #[test]
    fn draws_scaled_and_tinted() {
        let (w, h) = (40, 40);
        let mut buf = vec![0x101010u32; w * h];
        let mono = by_id("opencode").unwrap();
        draw(&mut buf, w, 4, 4, 24, mono, 0xff0000);
        assert!(buf.iter().any(|p| (p >> 16) & 0xff > 0x80), "tinted red");
        assert!(
            buf.iter().all(|p| p & 0xff00 <= 0x1000),
            "mono uses only the tint"
        );
        assert_eq!(buf[0], 0x101010, "outside untouched");
    }

    #[test]
    fn contact_sheet() {
        // RING_SNAPSHOT_DIR=dir cargo test icons: every icon on a dark tile.
        let (cell, cols) = (56, 8);
        let rows = ICONS.len().div_ceil(cols);
        let (w, h) = (cell * cols, cell * rows);
        let mut buf = vec![0x1c1d21u32; w * h];
        for (n, i) in ICONS.iter().enumerate() {
            let (x, y) = ((n % cols) * cell + 12, (n / cols) * cell + 12);
            draw(&mut buf, w, x, y, 32, i, 0xe8e8e8);
        }
        crate::chrome::tests::snapshot("icons", &buf, w, h);
    }
}
