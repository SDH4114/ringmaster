//! SIXEL graphics: `ESC P <P1;P2;P3> q <data> ESC \` to pixels. Pure.
//!
//! The data draws bands of six rows: `?`..`~` are six dots in a column,
//! `!n` repeats the next one, `#n` picks a color register (`#n;1;h;l;s` and
//! `#n;2;r;g;b` set it first), `$` goes back to the start of the band, `-`
//! to the next band, `"pan;pad;w;h` tells the dots' shape and the size.
//! (VT330/VT340 Programmer Reference Manual, volume 2, chapter 14; details
//! as in xterm's `graphics_sixel.c`.)

/// Color registers a program may use at most, and has at the start.
pub const MAX_REGISTERS: usize = 1024;
/// An image's longest side and most pixels. What lies beyond isn't drawn.
pub const MAX_WIDTH: usize = 8192;
pub const MAX_HEIGHT: usize = 8192;
pub const MAX_PIXELS: usize = 8192 * 4096;
/// Dots drawn for one image, overdrawn ones too: a few bytes can ask for a
/// whole row again and again.
const MAX_DOTS: usize = 4 * MAX_PIXELS;
/// Dots are at most this many pixels high or wide.
const MAX_ASPECT: u32 = 16;

/// The VT340's first registers, in percent; the others start black.
const DEFAULTS: [[u32; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];

#[derive(Debug, PartialEq)]
pub struct Sixel {
    /// The part something was drawn in (0×0 if nothing was).
    pub w: usize,
    pub h: usize,
    /// 0xAARRGGBB; dots nobody drew are 0.
    pub pixels: Vec<u32>,
    /// The size the image takes on the screen: what was drawn or, if
    /// larger, what the raster attributes say.
    pub area: (usize, usize),
    /// Dots nobody drew show the background color, not what was there
    /// before (P2 other than 1).
    pub background: bool,
}

/// Grows while it is drawn on, never from an announced size.
struct Canvas {
    stride: usize,
    pixels: Vec<u32>,
    /// What was drawn on.
    w: usize,
    h: usize,
    dots: usize,
}

impl Canvas {
    /// Makes room for `w`×`h`. False if that is too much.
    fn reach(&mut self, w: usize, h: usize) -> bool {
        if w > MAX_WIDTH || h > MAX_HEIGHT {
            return false;
        }
        let rows = self.pixels.len() / self.stride.max(1);
        let stride = if w > self.stride {
            w.max(self.stride * 2).clamp(64, MAX_WIDTH)
        } else {
            self.stride
        };
        let h = h.max(rows);
        if stride * h > MAX_PIXELS {
            return false;
        }
        if stride != self.stride {
            let mut wider = vec![0; stride * h];
            for (to, from) in wider
                .chunks_exact_mut(stride)
                .zip(self.pixels.chunks_exact(self.stride.max(1)))
            {
                to[..from.len()].copy_from_slice(from);
            }
            self.pixels = wider;
            self.stride = stride;
        } else if h > rows {
            self.pixels.resize(stride * h, 0);
        }
        true
    }

    /// `n` times the dots `bits` from (x, y) on.
    fn draw(&mut self, x: usize, y: usize, bits: u8, n: usize, color: u32) {
        let end = x.saturating_add(n).min(MAX_WIDTH);
        if bits == 0 || x >= end {
            return;
        }
        let tall = 8 - bits.leading_zeros() as usize;
        self.dots += (end - x) * bits.count_ones() as usize;
        if self.dots > MAX_DOTS || !self.reach(end, y + tall) {
            return;
        }
        for i in (0..tall).filter(|i| bits >> i & 1 == 1) {
            let row = (y + i) * self.stride;
            self.pixels[row + x..row + end].fill(color);
        }
        self.w = self.w.max(end);
        self.h = self.h.max(y + tall);
    }
}

/// `params` are the numbers before the `q`, `data` what follows it.
/// `registers`: how many colors the program may use. Never fails: what
/// can't be read is skipped.
pub fn decode(params: &[u16], data: &[u8], registers: usize) -> Sixel {
    let registers = registers.clamp(2, MAX_REGISTERS);
    let mut colors = vec![rgb(0, 0, 0); registers];
    for (c, [r, g, b]) in colors.iter_mut().zip(DEFAULTS) {
        *c = rgb(r, g, b);
    }
    let mut color = colors[3 % registers];
    let mut canvas = Canvas {
        stride: 0,
        pixels: Vec::new(),
        w: 0,
        h: 0,
        dots: 0,
    };
    let (mut x, mut y) = (0usize, 0usize);
    let mut declared = (0usize, 0usize);
    // How many pixels a dot is wide and high.
    let mut dot = (1usize, 1usize);
    let mut rest = data;
    while let [b, tail @ ..] = rest {
        rest = tail;
        match b {
            b'?'..=b'~' => {
                canvas.draw(x, y, b - b'?', 1, color);
                x = (x + 1).min(MAX_WIDTH);
            }
            b'!' => {
                let ([n, ..], _) = numbers(&mut rest);
                // Without a dot after it, it repeats nothing.
                if let [b @ b'?'..=b'~', tail @ ..] = rest {
                    rest = tail;
                    let n = (n as usize).clamp(1, MAX_WIDTH);
                    canvas.draw(x, y, b - b'?', n, color);
                    x = (x + n).min(MAX_WIDTH);
                }
            }
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y = (y + 6).min(MAX_HEIGHT);
            }
            b'#' => {
                let ([n, space, a, b, c], count) = numbers(&mut rest);
                if count == 0 {
                    continue;
                }
                // Too large numbers wrap, as on DEC's terminals.
                let n = n as usize % registers;
                if count >= 5 {
                    match space {
                        1 => colors[n] = hls(a, b, c),
                        2 => colors[n] = rgb(a, b, c),
                        _ => {}
                    }
                }
                color = colors[n];
            }
            b'"' => {
                let ([pan, pad, w, h, _], _) = numbers(&mut rest);
                let (pan, pad) = (pan.max(1), pad.max(1));
                let ratio = |a: u32, b: u32| ((a + b / 2) / b).clamp(1, MAX_ASPECT) as usize;
                dot = (ratio(pad, pan), ratio(pan, pad));
                declared = ((w as usize).min(MAX_WIDTH), (h as usize).min(MAX_HEIGHT));
            }
            _ => {}
        }
    }
    let Canvas {
        stride,
        mut pixels,
        w,
        h,
        ..
    } = canvas;
    if stride != w {
        for y in 1..h {
            pixels.copy_within(y * stride..y * stride + w, y * w);
        }
    }
    pixels.truncate(w * h);
    pixels.shrink_to_fit();
    let area = (w.max(declared.0), h.max(declared.1));
    let mut out = Sixel {
        w,
        h,
        pixels,
        area,
        background: params.get(1) != Some(&1),
    };
    let fits = area.0 * dot.0 <= MAX_WIDTH && area.1 * dot.1 <= MAX_HEIGHT;
    if dot != (1, 1) && fits && w * dot.0 * h * dot.1 <= MAX_PIXELS {
        out.stretch(dot);
    }
    out
}

impl Sixel {
    /// Every dot becomes `x`×`y` pixels.
    fn stretch(&mut self, (x, y): (usize, usize)) {
        let mut pixels = Vec::with_capacity(self.pixels.len() * x * y);
        for row in self.pixels.chunks_exact(self.w.max(1)) {
            let wide: Vec<u32> = row
                .iter()
                .flat_map(|&p| std::iter::repeat_n(p, x))
                .collect();
            for _ in 0..y {
                pixels.extend_from_slice(&wide);
            }
        }
        self.pixels = pixels;
        self.w *= x;
        self.h *= y;
        self.area = (self.area.0 * x, self.area.1 * y);
    }
}

/// The numbers `rest` starts with, separated by `;` (a missing one is 0),
/// and how many there were. More than five are read and dropped.
fn numbers(rest: &mut &[u8]) -> ([u32; 5], usize) {
    let mut out = [0u32; 5];
    let mut count = 0;
    while let [b, tail @ ..] = *rest {
        match b {
            b'0'..=b'9' => {
                count = count.max(1);
                if let Some(n) = out.get_mut(count - 1) {
                    *n = n.saturating_mul(10).saturating_add((b - b'0') as u32);
                }
            }
            b';' => count = count.max(1) + 1,
            // Line breaks may stand anywhere.
            b'\r' | b'\n' | b'\t' | b' ' => {}
            _ => break,
        }
        *rest = tail;
    }
    (out, count)
}

/// Percent to 0xffRRGGBB.
fn rgb(r: u32, g: u32, b: u32) -> u32 {
    let byte = |v: u32| (v.min(100) * 255 + 50) / 100;
    0xff00_0000 | byte(r) << 16 | byte(g) << 8 | byte(b)
}

/// Hue 0–360 (blue is at 0, red at 120, green at 240), lightness and
/// saturation in percent.
fn hls(h: u32, l: u32, s: u32) -> u32 {
    let (l, s) = (l.min(100) as f32 / 100.0, s.min(100) as f32 / 100.0);
    // Red at 0, as everywhere else.
    let h = ((h % 360 + 240) % 360) as f32 / 60.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let byte = |v: f32| ((v + m) * 255.0 + 0.5) as u32;
    0xff00_0000 | byte(r) << 16 | byte(g) << 8 | byte(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: u32 = 0xffff0000;
    const GREEN: u32 = 0xff00ff00;
    const BLUE: u32 = 0xff0000ff;

    fn six(data: &str) -> Sixel {
        decode(&[], data.as_bytes(), MAX_REGISTERS)
    }

    #[test]
    fn dots_bands_and_colors() {
        // Column 1: the top dot red, the bottom one blue over it in a
        // second pass; band 2: one green dot.
        let s = six("#1;2;100;0;0#2;2;0;0;100#3;2;0;100;0#1@?$#2_-#3@");
        assert_eq!((s.w, s.h), (1, 7));
        assert_eq!(s.pixels, [RED, 0, 0, 0, 0, BLUE, GREEN]);
        assert_eq!(s.area, (1, 7));
    }

    #[test]
    fn repeats_and_the_raster_size() {
        let s = six("\"1;1;5;8#1;2;100;0;0!3@");
        assert_eq!((s.w, s.h, s.area), (3, 1, (5, 8)));
        assert_eq!(s.pixels, [RED; 3]);
        // A blank one moves on and draws nothing; 0 counts as 1.
        let s = six("#1;2;100;0;0!2?!0@");
        assert_eq!((s.w, s.pixels), (3, vec![0, 0, RED]));
        // Something larger than it said wins.
        assert_eq!(six("\"1;1;1;1!4~").area, (4, 6));
    }

    #[test]
    fn colors_in_hls_and_the_first_registers() {
        for (hue, want) in [(0, BLUE), (120, RED), (240, GREEN), (360, BLUE)] {
            assert_eq!(hls(hue, 50, 100), want, "hue {hue}");
        }
        assert_eq!(hls(77, 100, 0), 0xffffffff);
        assert_eq!(six("#1;1;120;50;100@").pixels, [RED]);
        // The VT340's register 2, and numbers that wrap.
        assert_eq!(six("#2@").pixels, [0xffcc2121]);
        assert_eq!(decode(&[], b"#18@", 16).pixels, [0xffcc2121]);
        // More than 100 % is 100 %.
        assert_eq!(six("#1;2;900;0;0@").pixels, [RED]);
    }

    #[test]
    fn dots_that_are_not_square() {
        let s = six("\"2;1;1;1#1;2;100;0;0@");
        assert_eq!((s.w, s.h, s.area), (1, 2, (1, 2)));
        assert_eq!(s.pixels, [RED, RED]);
        let s = six("\"1;3;2;1#1;2;100;0;0?@");
        assert_eq!((s.w, s.h, s.area), (6, 1, (6, 1)));
        assert_eq!(s.pixels, [0, 0, 0, RED, RED, RED]);
    }

    #[test]
    fn what_was_not_drawn_is_background_unless_asked() {
        assert!(decode(&[], b"@", 256).background);
        assert!(decode(&[0, 0], b"@", 256).background);
        assert!(decode(&[0, 2, 0], b"@", 256).background);
        assert!(!decode(&[0, 1], b"@", 256).background);
    }

    #[test]
    fn sizes_have_limits_and_nothing_is_reserved_ahead() {
        // Announced only: no pixels.
        let s = six("\"1;1;4000000000;99999999999");
        assert_eq!((s.w, s.h, s.pixels.capacity()), (0, 0, 0));
        assert_eq!(s.area, (MAX_WIDTH, MAX_HEIGHT));
        // Drawn: cut at the limits.
        let s = six("!4000000000~!5~");
        assert_eq!((s.w, s.h), (MAX_WIDTH, 6));
        let s = six(&"!9000~-".repeat(2000));
        assert!(s.w * s.h <= MAX_PIXELS && s.h > 4000, "{}x{}", s.w, s.h);
        // A row drawn a million times ends at some point.
        let s = six(&"!8192~$".repeat(1_000_000));
        assert_eq!((s.w, s.h), (MAX_WIDTH, 6));
    }

    #[test]
    fn random_data_never_panics() {
        let mut seed = 0x5eed_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        const LIKELY: &[u8] = b"~?@AN!!##\"$--;;;0123456789\n";
        for round in 0..3000 {
            let len = next() as usize % 200;
            let data: Vec<u8> = (0..len)
                .map(|_| match next() {
                    n if n % 8 == 0 => (n >> 8) as u8,
                    n => LIKELY[(n >> 8) as usize % LIKELY.len()],
                })
                .collect();
            let params: Vec<u16> = (0..next() % 4).map(|_| next() as u16).collect();
            let s = decode(&params, &data, next() as usize % 2000);
            assert_eq!(s.pixels.len(), s.w * s.h, "round {round}");
            assert!(s.area.0 >= s.w && s.area.1 >= s.h);
        }
    }
}
