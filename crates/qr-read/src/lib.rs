//! Reads the setup link of a one-time code from a picture (OTP-002): a file or the clipboard, never a camera. The
//! picture comes from anywhere, so it is decoded with limits and a decoder that panics costs only this attempt. What it
//! says is a secret: the decoded picture, its small and grey copies and the texts are wiped, and no error repeats any of
//! it. Not wiped, because the libraries keep them to themselves: what a decoder holds while it works, and the black and
//! white copy of the QR reader.

#![forbid(unsafe_code)]

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::io::Cursor;
use zeroize::{Zeroize as _, Zeroizing};

/// The largest picture file read.
pub const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_SIDE: u32 = 10_000;
/// Enough for a photo of 48 megapixels.
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
/// Larger pictures are also tried at this size: a code that fills a sharp photo is found more surely in a smaller one.
const SMALL: u32 = 1200;

/// Why there is no setup link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Not a PNG, JPEG, WebP, GIF or BMP picture, or a damaged one.
    NotAPicture,
    TooLarge,
    /// No QR code that can be read.
    NoCode,
    /// A QR code for something else.
    OtherCode,
    /// Several setup codes: which one is meant isn't guessed.
    Several,
}

/// The one `otpauth://` or `otpauth-migration://` text in the picture. Whether it can be used is for the vault to say.
pub fn setup_link(picture: &[u8]) -> Result<Zeroizing<String>, Why> {
    if picture.len() as u64 > MAX_FILE {
        return Err(Why::TooLarge);
    }
    std::panic::catch_unwind(|| read(picture)).unwrap_or(Err(Why::NotAPicture))
}

/// A decoded picture that is wiped when it goes, whichever way out is taken.
struct Wiped(DynamicImage);

impl Drop for Wiped {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn wipe(img: &mut DynamicImage) {
    match img {
        DynamicImage::ImageLuma8(b) => b.as_mut().zeroize(),
        DynamicImage::ImageLumaA8(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgb8(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgba8(b) => b.as_mut().zeroize(),
        DynamicImage::ImageLuma16(b) => b.as_mut().zeroize(),
        DynamicImage::ImageLumaA16(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgb16(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgba16(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgb32F(b) => b.as_mut().zeroize(),
        DynamicImage::ImageRgba32F(b) => b.as_mut().zeroize(),
        // A kind of a later version of the library: the test below names it.
        _ => {}
    }
}

struct Grey {
    width: usize,
    height: usize,
    pixels: Zeroizing<Vec<u8>>,
}

impl Grey {
    /// Over white: a code on a transparent background is drawn for a white page.
    fn of(img: &DynamicImage) -> Grey {
        let rgba = Zeroizing::new(img.to_rgba8().into_raw());
        let pixels = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let grey =
                    (u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000;
                let a = u32::from(p[3]);
                u8::try_from((grey * a + 255 * (255 - a)) / 255).unwrap_or(255)
            })
            .collect();
        Grey {
            width: img.width() as usize,
            height: img.height() as usize,
            pixels: Zeroizing::new(pixels),
        }
    }

    /// The texts of the codes in it; `inverted`: light on dark, as in a dark theme.
    fn texts(&self, inverted: bool) -> Vec<Zeroizing<String>> {
        let flip = if inverted { 255 } else { 0 };
        let mut found =
            rqrr::PreparedImage::prepare_from_greyscale(self.width, self.height, |x, y| {
                self.pixels
                    .get(y * self.width + x)
                    .map_or(255, |p| p ^ flip)
            });
        (found.detect_grids().iter())
            .filter_map(|g| g.decode().ok())
            .map(|(_, text)| Zeroizing::new(text))
            .collect()
    }
}

fn read(picture: &[u8]) -> Result<Zeroizing<String>, Why> {
    let refused = |e: image::ImageError| match e {
        image::ImageError::Limits(_) => Why::TooLarge,
        _ => Why::NotAPicture,
    };
    let mut reader = ImageReader::new(Cursor::new(picture))
        .with_guessed_format()
        .map_err(|_| Why::NotAPicture)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(refused)?;
    // Not every decoder keeps to the memory limit by itself.
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(Why::NotAPicture);
    }
    if u64::from(w) * u64::from(h) * 4 > MAX_ALLOC || decoder.total_bytes() > MAX_ALLOC {
        return Err(Why::TooLarge);
    }
    let whole = Wiped(DynamicImage::from_decoder(decoder).map_err(refused)?);
    let small = (w.max(h) > SMALL).then(|| Wiped(whole.0.thumbnail(SMALL, SMALL)));
    let mut other = false;
    for img in [Some(&whole), small.as_ref()].into_iter().flatten() {
        let grey = Grey::of(&img.0);
        for inverted in [false, true] {
            let mut links = Vec::new();
            for text in grey.texts(inverted) {
                if !is_setup(&text) {
                    other = true;
                } else if !links.contains(&text) {
                    links.push(text);
                }
            }
            if links.len() > 1 {
                return Err(Why::Several);
            }
            if let Some(link) = links.pop() {
                return Ok(link);
            }
        }
    }
    Err(if other { Why::OtherCode } else { Why::NoCode })
}

fn is_setup(text: &str) -> bool {
    ["otpauth://", "otpauth-migration://"]
        .iter()
        .any(|s| (text.get(..s.len())).is_some_and(|p| p.eq_ignore_ascii_case(s)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, ImageFormat, Luma, Rgba, RgbaImage};

    const LINK: &str = "otpauth://totp/Lab:ops?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Lab";

    /// The code of `text`, `px` pixels per module, with its quiet zone.
    fn code(text: &str, px: u32) -> GrayImage {
        let qr = qrcode::QrCode::new(text).expect("fits");
        let n = qr.width() as u32;
        let dark = qr.to_colors();
        GrayImage::from_fn((n + 8) * px, (n + 8) * px, |x, y| {
            let (x, y) = (x / px, y / px);
            let inside = (4..n + 4).contains(&x) && (4..n + 4).contains(&y);
            let on = inside && dark[((y - 4) * n + x - 4) as usize] == qrcode::Color::Dark;
            Luma([if on { 0 } else { 255 }])
        })
    }

    fn file(img: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.into().write_to(&mut out, format).expect("encode");
        out.into_inner()
    }

    /// Codes side by side, as on a page with several accounts.
    fn page(texts: &[&str]) -> GrayImage {
        let codes: Vec<GrayImage> = texts.iter().map(|t| code(t, 4)).collect();
        let w = codes.iter().map(|c| c.width() + 20).sum();
        let h = codes.iter().map(|c| c.height()).max().unwrap_or(1) + 40;
        let mut page = GrayImage::from_pixel(w, h, Luma([255]));
        let mut x = 10;
        for c in &codes {
            image::imageops::replace(&mut page, c, i64::from(x), 20);
            x += c.width() + 20;
        }
        page
    }

    #[test]
    fn a_setup_code_is_read_from_every_format() {
        for (px, format) in [
            (3, ImageFormat::Png),
            (6, ImageFormat::Bmp),
            (8, ImageFormat::Jpeg),
            (4, ImageFormat::WebP),
            (4, ImageFormat::Gif),
        ] {
            let img: DynamicImage = match format {
                ImageFormat::Gif | ImageFormat::WebP => {
                    DynamicImage::from(code(LINK, px)).to_rgba8().into()
                }
                _ => code(LINK, px).into(),
            };
            let got = setup_link(&file(img, format));
            assert_eq!(got.as_ref().map(|t| t.as_str()), Ok(LINK), "{format:?}");
        }
    }

    #[test]
    fn dark_transparent_and_large_pictures_are_read() {
        let mut dark = code(LINK, 4);
        image::imageops::invert(&mut dark);
        let plain = code(LINK, 4);
        // Black where the code is, nothing elsewhere.
        let clear = RgbaImage::from_fn(plain.width(), plain.height(), |x, y| {
            let on = plain.get_pixel(x, y).0[0] == 0;
            Rgba([0, 0, 0, if on { 255 } else { 0 }])
        });
        let mut large = GrayImage::from_pixel(4000, 3000, Luma([200]));
        image::imageops::replace(&mut large, &code(LINK, 20), 900, 500);
        for (name, img) in [
            ("dark", DynamicImage::from(dark)),
            ("transparent", clear.into()),
            ("large", large.into()),
        ] {
            let got = setup_link(&file(img, ImageFormat::Png));
            assert_eq!(got.as_ref().map(|t| t.as_str()), Ok(LINK), "{name}");
        }
    }

    #[test]
    fn the_decoded_picture_is_wiped() {
        use image::ColorType as C;
        for color in [
            C::L8,
            C::La8,
            C::Rgb8,
            C::Rgba8,
            C::L16,
            C::La16,
            C::Rgb16,
            C::Rgba16,
            C::Rgb32F,
            C::Rgba32F,
        ] {
            let mut img = DynamicImage::new(3, 2, color);
            image::imageops::invert(&mut img);
            assert!(img.as_bytes().iter().any(|b| *b != 0), "{color:?}");
            wipe(&mut img);
            assert!(img.as_bytes().iter().all(|b| *b == 0), "{color:?}");
        }
    }

    #[test]
    fn only_one_setup_code_is_taken() {
        let png = |t: &[&str]| setup_link(&file(page(t), ImageFormat::Png));
        let other = LINK.replace("GEZD", "MFRG");
        assert_eq!(png(&[LINK, &other]), Err(Why::Several));
        // The same one twice, or beside a web address, leaves no doubt.
        assert_eq!(png(&[LINK, LINK]).as_ref().map(|t| t.as_str()), Ok(LINK));
        let beside = png(&["https://example.org/app", LINK]);
        assert_eq!(beside.as_ref().map(|t| t.as_str()), Ok(LINK));
        assert_eq!(png(&["https://example.org/app"]), Err(Why::OtherCode));
        let export = "otpauth-migration://offline?data=AAAA";
        assert_eq!(png(&[export]).as_ref().map(|t| t.as_str()), Ok(export));
    }

    #[test]
    fn what_is_no_picture_with_a_code_is_refused() {
        let empty = GrayImage::from_pixel(300, 300, Luma([255]));
        assert_eq!(setup_link(&file(empty, ImageFormat::Png)), Err(Why::NoCode));
        for bad in [
            &b""[..],
            b"otpauth://totp/x?secret=GEZD",
            b"\x89PNG\r\n\x1a\n",
        ] {
            assert_eq!(setup_link(bad), Err(Why::NotAPicture));
        }
        // Cut anywhere, or with a byte changed: an answer, never a panic.
        let png = file(code(LINK, 2), ImageFormat::Png);
        for n in (0..png.len()).step_by(37) {
            let _ = setup_link(&png[..n]);
            let mut b = png.clone();
            b[n] ^= 0x55;
            let _ = setup_link(&b);
        }
        // Noise with a fixed seed.
        let mut x = 0x2545_f491u32;
        let noise = GrayImage::from_fn(400, 400, |_, _| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            Luma([if x & 1 == 0 { 0 } else { 255 }])
        });
        assert_eq!(setup_link(&file(noise, ImageFormat::Png)), Err(Why::NoCode));
    }

    #[test]
    fn a_picture_that_says_it_is_huge_is_refused_before_it_is_decoded() {
        // A BMP header for 30000 x 30000 pixels with no data behind it.
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0; 8]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&30_000i32.to_le_bytes());
        bmp.extend_from_slice(&30_000i32.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        assert_eq!(setup_link(&bmp), Err(Why::TooLarge));
    }
}
