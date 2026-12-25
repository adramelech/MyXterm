use crate::Refused;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

/// The longest side that is decoded, and the longest that is kept (larger ones are made smaller).
pub const MAX_SIDE: u32 = 4096;
const MAX_DECODE_SIDE: u32 = 20_000;
/// Memory one image may take while it is decoded: 40 megapixels.
const MAX_ALLOC: u64 = 160 << 20;

/// An image ready to draw.
pub struct Picture {
    /// Its size in the file.
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
    /// What is drawn: at most [`MAX_SIDE`] a side, 4 bytes a pixel in the order BGRA.
    pub shown_width: u32,
    pub shown_height: u32,
    pub bgra: Vec<u8>,
}

/// Only formats with a decoder in safe Rust, told by their first bytes. SVG is text here: it could load other files.
pub(crate) fn kind(head: &[u8]) -> Option<ImageFormat> {
    match head {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(ImageFormat::Png),
        [0xff, 0xd8, 0xff, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(ImageFormat::Gif),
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
        ] => Some(ImageFormat::WebP),
        // Two letters are not enough: the reserved fields are zero and the header's size is a known one.
        [
            b'B',
            b'M',
            _,
            _,
            _,
            _,
            0,
            0,
            0,
            0,
            _,
            _,
            _,
            _,
            12 | 40 | 52 | 56 | 64 | 108 | 124,
            0,
            0,
            0,
            ..,
        ] => Some(ImageFormat::Bmp),
        _ => None,
    }
}

pub(crate) fn decode(format: ImageFormat, data: &[u8]) -> Result<Picture, Refused> {
    // A decoder that panics on a damaged file must not take more than this preview with it.
    std::panic::catch_unwind(|| decode_inner(format, data)).unwrap_or(Err(Refused::Damaged))
}

fn decode_inner(format: ImageFormat, data: &[u8]) -> Result<Picture, Refused> {
    let refused = |e: image::ImageError| match e {
        image::ImageError::Limits(_) => Refused::TooLarge,
        _ => Refused::Damaged,
    };
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(refused)?;
    // Not every decoder keeps to the memory limit by itself.
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(Refused::Damaged);
    }
    if u64::from(width) * u64::from(height) * 4 > MAX_ALLOC || decoder.total_bytes() > 2 * MAX_ALLOC
    {
        return Err(Refused::TooLarge);
    }
    let turn = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(refused)?;
    if let Some(turn) = turn {
        img.apply_orientation(turn);
    }
    let (width, height) = (img.width(), img.height());
    if width.max(height) > MAX_SIDE {
        img = img.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let mut pixels = img.into_rgba8();
    for p in pixels.pixels_mut() {
        p.0.swap(0, 2);
    }
    Ok(Picture {
        width,
        height,
        format: match format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Gif => "GIF",
            ImageFormat::WebP => "WebP",
            _ => "BMP",
        },
        shown_width: pixels.width(),
        shown_height: pixels.height(),
        bgra: pixels.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([10, 20, 30]));
        img.write_to(&mut out, format).expect("encode");
        out.into_inner()
    }

    #[test]
    fn every_format_is_told_by_its_first_bytes_and_drawn() {
        for (format, name) in [
            (ImageFormat::Png, "PNG"),
            (ImageFormat::Gif, "GIF"),
            (ImageFormat::WebP, "WebP"),
            (ImageFormat::Bmp, "BMP"),
            (ImageFormat::Jpeg, "JPEG"),
        ] {
            let data = file(6, 4, format);
            assert_eq!(kind(&data), Some(format));
            let p = decode(format, &data).expect(name);
            assert_eq!((p.width, p.height, p.format), (6, 4, name));
            assert_eq!(p.bgra.len(), 6 * 4 * 4);
            if format == ImageFormat::Png {
                assert_eq!(p.bgra[..4], [30, 20, 10, 255], "BGRA");
            }
            assert_eq!(
                decode(format, &data[..data.len() / 3]).err(),
                Some(Refused::Damaged),
                "{name}"
            );
        }
        assert_eq!(kind(b"BMW and other cars, a list"), None);
    }

    #[test]
    fn a_large_image_is_drawn_smaller_but_says_its_size() {
        let p = decode(ImageFormat::Png, &file(5000, 10, ImageFormat::Png)).expect("png");
        assert_eq!((p.width, p.height, p.shown_width), (5000, 10, MAX_SIDE));
    }

    /// A few bytes that promise a huge image: refused before any memory is taken.
    #[test]
    fn a_huge_image_is_refused_from_its_header() {
        let mut bomb = file(1, 1, ImageFormat::Bmp);
        bomb[18..22].copy_from_slice(&19_000u32.to_le_bytes());
        bomb[22..26].copy_from_slice(&19_000u32.to_le_bytes());
        assert_eq!(
            decode(ImageFormat::Bmp, &bomb).err(),
            Some(Refused::TooLarge)
        );
        let wide = file(MAX_DECODE_SIDE + 1, 1, ImageFormat::Png);
        assert_eq!(
            decode(ImageFormat::Png, &wide).err(),
            Some(Refused::TooLarge)
        );
    }
}
