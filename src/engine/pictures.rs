//! Picture files a program sends (iTerm2's protocol) to pixels: PNG with
//! the `png` crate; JPEG, GIF (its first frame) and WebP with what the
//! system has: ImageIO on macOS, ImageMagick on Linux like `ring view`.

use super::graphics;

/// Width, height, premultiplied 0xAARRGGBB.
pub type Pixels = (usize, usize, Vec<u32>);

/// A file may say it is this large (width × height) at most.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
/// Photos are made at most this wide and high while they are read.
const MAX_SIDE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Png,
    Jpeg,
    Gif,
    WebP,
}

impl Kind {
    fn of(bytes: &[u8]) -> Option<Kind> {
        Some(match bytes {
            [0x89, b'P', b'N', b'G', ..] => Kind::Png,
            [0xff, 0xd8, 0xff, ..] => Kind::Jpeg,
            [b'G', b'I', b'F', b'8', ..] => Kind::Gif,
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Kind::WebP,
            _ => return None,
        })
    }
}

/// The size a file's first bytes announce, where that is simple to read.
fn announced(kind: Kind, b: &[u8]) -> Option<(u64, u64)> {
    match kind {
        Kind::Png => {
            let n = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as u64);
            Some((n(16)?, n(20)?))
        }
        Kind::Gif => {
            let n = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as u64);
            Some((n(6)?, n(8)?))
        }
        // Start of frame: FF C0..CF (but C4, C8, CC), length, bits, height, width.
        Kind::Jpeg => {
            let mut at = 2;
            loop {
                let [0xff, mark, l1, l2, ..] = *b.get(at..)? else {
                    return None;
                };
                match mark {
                    0xff => at += 1,
                    0xc0..=0xcf if ![0xc4, 0xc8, 0xcc].contains(&mark) => {
                        let n = |i: usize| {
                            Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?) as u64)
                        };
                        return Some((n(at + 7)?, n(at + 5)?));
                    }
                    0xd8..=0xda => return None,
                    _ => at += 2 + u16::from_be_bytes([l1, l2]) as usize,
                }
            }
        }
        // At most 16383 × 16383; checked by what reads it.
        Kind::WebP => Some((1, 1)),
    }
}

pub fn decode(bytes: &[u8]) -> Result<Pixels, String> {
    let kind = Kind::of(bytes).ok_or("not a PNG, JPEG, GIF or WebP picture")?;
    let (w, h) = announced(kind, bytes).ok_or("the file is damaged")?;
    if w == 0 || h == 0 {
        return Err("the picture is empty".into());
    }
    if w * h > MAX_PIXELS {
        return Err(format!("{w}×{h} pixels are too many"));
    }
    match kind {
        Kind::Png => graphics::decode_png(bytes).map_err(|_| "the file is damaged".into()),
        _ => system::decode(kind, bytes),
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Kind, MAX_PIXELS, MAX_SIDE, Pixels};
    use objc2_core_foundation::{
        CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
        kCFBooleanTrue,
    };
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo,
    };
    use std::ffi::c_void;
    use std::ptr::NonNull;

    // Apple's ImageIO, "CGImageSource Reference".
    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(
            data: &CFData,
            options: *const c_void,
        ) -> Option<NonNull<CFType>>;
        fn CGImageSourceCreateImageAtIndex(
            source: &CFType,
            index: usize,
            options: *const c_void,
        ) -> Option<NonNull<CGImage>>;
        fn CGImageSourceCreateThumbnailAtIndex(
            source: &CFType,
            index: usize,
            options: &CFDictionary<CFString, CFType>,
        ) -> Option<NonNull<CGImage>>;
        static kCGImageSourceCreateThumbnailFromImageAlways: &'static CFString;
        static kCGImageSourceCreateThumbnailWithTransform: &'static CFString;
        static kCGImageSourceThumbnailMaxPixelSize: &'static CFString;
    }

    pub fn decode(_kind: Kind, bytes: &[u8]) -> Result<Pixels, String> {
        read(bytes).ok_or_else(|| "the file is damaged".into())
    }

    fn read(bytes: &[u8]) -> Option<Pixels> {
        let data = CFData::from_bytes(bytes);
        // SAFETY: ImageIO functions as documented; "Create" hands over one
        // reference, which `from_raw` takes.
        let (source, whole) = unsafe {
            let source = CGImageSourceCreateWithData(&data, std::ptr::null())?;
            let source = CFRetained::from_raw(source);
            // Not decoded yet: it only says how large it is.
            let whole = CGImageSourceCreateImageAtIndex(&source, 0, std::ptr::null())?;
            (source, CFRetained::from_raw(whole))
        };
        let (w, h) = (CGImage::width(Some(&whole)), CGImage::height(Some(&whole)));
        if w == 0 || h == 0 || (w * h) as u64 > MAX_PIXELS {
            return None;
        }
        // The "thumbnail" is the whole picture, turned as the camera was
        // held.
        let side = CFNumber::new_isize(w.max(h).min(MAX_SIDE) as isize);
        // SAFETY: constants of the frameworks; the dictionary holds what
        // the documentation asks for.
        let image = unsafe {
            let yes: &CFType = kCFBooleanTrue?;
            let options = CFDictionary::from_slices(
                &[
                    kCGImageSourceCreateThumbnailFromImageAlways,
                    kCGImageSourceCreateThumbnailWithTransform,
                    kCGImageSourceThumbnailMaxPixelSize,
                ],
                &[yes, yes, &side],
            );
            CFRetained::from_raw(CGImageSourceCreateThumbnailAtIndex(&source, 0, &options)?)
        };
        let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
        let mut pixels = vec![0u32; w * h];
        let space = CGColorSpace::new_device_rgb()?;
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        // SAFETY: the buffer has w*h pixels of 4 bytes and outlives the
        // context, which ends with this block.
        unsafe {
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                info,
            )?;
            let all = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
            CGContext::draw_image(Some(&ctx), all, Some(&image));
        }
        Some((w, h, pixels))
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use super::{Kind, MAX_SIDE, Pixels, graphics};
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    /// The terminal waits for it.
    const LIMIT: Duration = Duration::from_secs(5);

    pub fn decode(kind: Kind, bytes: &[u8]) -> Result<Pixels, String> {
        // The format is named, so ImageMagick doesn't guess one that reads
        // other files or runs programs; `[0]` = the first frame.
        let input = match kind {
            Kind::Jpeg => "jpeg:-[0]",
            Kind::Gif => "gif:-[0]",
            _ => "webp:-[0]",
        };
        let png = convert("magick", input, bytes).or_else(|e| match e {
            // ImageMagick 6 calls it `convert`.
            None => convert("convert", input, bytes),
            e => Err(e),
        });
        let png = png.map_err(|e| e.unwrap_or("needs ImageMagick".into()))?;
        graphics::decode_png(&png).map_err(|_| "ImageMagick couldn't read it".into())
    }

    /// Err(None): there is no such program.
    fn convert(program: &str, input: &str, bytes: &[u8]) -> Result<Vec<u8>, Option<String>> {
        let mut child = Command::new(program)
            .args(["-limit", "memory", "512MiB", "-limit", "disk", "0", input])
            .args(["-auto-orient", "-resize"])
            .arg(format!("{MAX_SIDE}x{MAX_SIDE}>"))
            .arg("png:-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| None)?;
        let (mut stdin, mut stdout) = (child.stdin.take(), child.stdout.take());
        let bytes = bytes.to_vec();
        std::thread::spawn(move || {
            if let Some(pipe) = &mut stdin {
                // It may end before it read everything.
                let _ = pipe.write_all(&bytes);
            }
        });
        let (send, done) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let ok = stdout
                .as_mut()
                .is_some_and(|pipe| pipe.read_to_end(&mut out).is_ok());
            let _ = send.send(ok.then_some(out));
        });
        let out = done.recv_timeout(LIMIT).ok().flatten();
        if out.is_none() {
            let _ = child.kill();
        }
        let ended = child.wait().is_ok_and(|s| s.success());
        out.filter(|o| ended && !o.is_empty())
            .ok_or(Some("ImageMagick couldn't read it".into()))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// 2×1: red, then blue at half alpha.
    pub fn png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 128])
            .unwrap();
        drop(w);
        out
    }

    /// 1×1, red (GIF89a, two colors, LZW).
    #[cfg(target_os = "macos")]
    const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\x00\x2c\
        \x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";

    #[test]
    fn png_and_what_is_none() {
        assert_eq!(
            decode(&png()).unwrap(),
            (2, 1, vec![0xffff0000, 0x80000080])
        );
        for (bytes, why) in [
            (&b"%PDF-1.4"[..], "not a PNG"),
            (b"", "not a PNG"),
            (b"\x89PNG\r\n", "damaged"),
            (b"GIF89a\x00\x00\x00\x00", "empty"),
            (b"\xff\xd8\xff\xe0\x00\x10", "damaged"),
        ] {
            let e = decode(bytes).unwrap_err();
            assert!(e.contains(why), "{bytes:?}: {e}");
        }
    }

    #[test]
    fn an_announced_size_is_checked_first() {
        let mut big = png();
        big[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        assert!(decode(&big).unwrap_err().contains("too many"));
        let jpeg = b"\xff\xd8\xff\xe0\x00\x04ab\xff\xc0\x00\x11\x08\xff\xff\xff\xfe\x03";
        assert_eq!(announced(Kind::Jpeg, jpeg), Some((0xfffe, 0xffff)));
        assert!(decode(jpeg).unwrap_err().contains("too many"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn gif_with_the_system() {
        let (w, h, px) = decode(GIF).unwrap();
        assert_eq!((w, h), (1, 1));
        // Its colors may go through a color profile.
        let near = |c: u32, want: u32| c.abs_diff(want) < 60;
        assert!(px[0] >> 24 == 255 && near(px[0] >> 16 & 255, 255) && near(px[0] & 255, 0));
        assert!(decode(&GIF[..20]).is_err());
    }

    /// 4×2, red on the left, blue on the right, with the note that the
    /// camera was held upright (EXIF orientation 6).
    #[cfg(target_os = "macos")]
    const JPEG: &str = "\
        /9j/4QAiRXhpZgAATU0AKgAAAAgAAQESAAMAAAABAAYAAAAAAAD/wAARCAACAAQDASIA\
        AhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIE\
        AwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcY\
        GRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWG\
        h4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi\
        4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL\
        /8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMz\
        UvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hp\
        anN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbH\
        yMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9sAQwACAgICAgIDAgIDBQMDAwUG\
        BQUFBQYIBgYGBgYICggICAgICAoKCgoKCgoKDAwMDAwMDg4ODg4PDw8PDw8PDw8P/9sA\
        QwECAgIEBAQHBAQHEAsJCxAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ\
        EBAQEBAQEBAQEBAQEBAQ/90ABAAB/9oADAMBAAIRAxEAPwD8ovHn/I133/bL/wBFLXIV\
        1/jz/ka77/tl/wCilrkK/wBp/An/AJIjI/8AsEw//pmBy+M//JYZz/2E1/8A07M//9k=";

    #[test]
    #[cfg(target_os = "macos")]
    fn jpeg_with_the_system_the_right_way_up() {
        let file = super::super::grid::base64_decode(JPEG).unwrap();
        let (w, h, px) = decode(&file).unwrap();
        assert_eq!((w, h), (2, 4));
        let (top, bottom) = (px[0], px[7]);
        assert!(top >> 16 & 255 > 150 && top & 255 < 100, "{top:x}");
        assert!(bottom & 255 > 150 && bottom >> 16 & 255 < 100, "{bottom:x}");
    }
}
