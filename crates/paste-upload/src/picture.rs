//! A clipboard picture as a file.
//!
//! Any program can put anything on the clipboard, so the bytes are looked at, not the label: a known format, a bounded
//! size, and it has to decode. What Windows and macOS hand out as raw bitmaps (BMP, TIFF) becomes a PNG; the other
//! formats are sent byte for byte.

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

/// The longest side of a picture that is decoded.
const MAX_SIDE: u32 = 20_000;
/// Memory one picture may take while it is decoded: 40 megapixels.
const MAX_ALLOC: u64 = 160 << 20;
/// Bytes taken from the clipboard: a raw bitmap of that size with its header.
pub const MAX_CLIPBOARD: usize = (160 << 20) + 4096;
/// Bytes of the file that is sent.
pub const MAX_FILE: usize = 64 << 20;
/// The small copy to show, at two pixels a point.
const THUMB: (u32, u32) = (480, 240);

/// Why there is no file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    /// Not a picture, damaged, or of a kind that isn't handled (SVG, icons).
    Unreadable,
}

/// The file to send.
pub struct Picture {
    pub bytes: Vec<u8>,
    pub extension: &'static str,
    pub width: u32,
    pub height: u32,
    pub thumb: Thumb,
}

/// The small copy: 4 bytes a pixel, in the order BGRA.
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Checks and, where needed, re-encodes the picture. Takes a while for a large one: not on the interface's thread.
pub fn prepare(bytes: Vec<u8>) -> Result<Picture, Refused> {
    if bytes.len() > MAX_CLIPBOARD {
        return Err(Refused::TooLarge);
    }
    // A decoder that panics on odd bytes takes only this paste with it.
    std::panic::catch_unwind(move || prepare_inner(bytes)).unwrap_or(Err(Refused::Unreadable))
}

fn prepare_inner(bytes: Vec<u8>) -> Result<Picture, Refused> {
    let refused = |e: image::ImageError| match e {
        image::ImageError::Limits(_) => Refused::TooLarge,
        _ => Refused::Unreadable,
    };
    let format = image::guess_format(&bytes).map_err(refused)?;
    let (extension, raw) = match format {
        ImageFormat::Png => ("png", false),
        ImageFormat::Jpeg => ("jpg", false),
        ImageFormat::Gif => ("gif", false),
        ImageFormat::WebP => ("webp", false),
        ImageFormat::Bmp | ImageFormat::Tiff => ("png", true),
        _ => return Err(Refused::Unreadable),
    };
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(refused)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(Refused::Unreadable);
    }
    // Not every decoder keeps to the memory limit by itself.
    if u64::from(width) * u64::from(height) * 4 > MAX_ALLOC || decoder.total_bytes() > 2 * MAX_ALLOC
    {
        return Err(Refused::TooLarge);
    }
    let turn = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(refused)?;
    let bytes = if raw {
        // Some programs leave the fourth byte of a bitmap at zero: "transparent" everywhere, which nobody meant.
        if let DynamicImage::ImageRgba8(i) = &mut img
            && i.pixels().all(|p| p.0[3] == 0)
        {
            i.pixels_mut().for_each(|p| p.0[3] = 255);
        }
        drop(bytes);
        let mut out = Vec::new();
        let to =
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
        img.write_with_encoder(to).map_err(refused)?;
        out
    } else {
        bytes
    };
    if bytes.len() > MAX_FILE {
        return Err(Refused::TooLarge);
    }
    if let Some(turn) = turn {
        img.apply_orientation(turn);
    }
    let (width, height) = (img.width(), img.height());
    if width > THUMB.0 || height > THUMB.1 {
        img = img.thumbnail(THUMB.0, THUMB.1);
    }
    let mut small = img.into_rgba8();
    small.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Ok(Picture {
        bytes,
        extension,
        width,
        height,
        thumb: Thumb {
            width: small.width(),
            height: small.height(),
            bgra: small.into_raw(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(w, h, image::Rgb([10, 20, 30]))
            .write_to(&mut out, format)
            .expect("encode");
        out.into_inner()
    }

    #[test]
    fn files_go_as_they_are_and_bitmaps_become_png() {
        for (format, ext) in [
            (ImageFormat::Png, "png"),
            (ImageFormat::Jpeg, "jpg"),
            (ImageFormat::Gif, "gif"),
            (ImageFormat::WebP, "webp"),
        ] {
            let data = file(6, 4, format);
            let p = prepare(data.clone()).expect(ext);
            assert_eq!((p.extension, p.width, p.height), (ext, 6, 4));
            assert_eq!(p.bytes, data, "{ext} untouched");
        }
        for format in [ImageFormat::Bmp, ImageFormat::Tiff] {
            let p = prepare(file(6, 4, format)).expect("bitmap");
            assert_eq!(p.extension, "png");
            let back = image::load_from_memory(&p.bytes).expect("png").into_rgb8();
            assert_eq!(back.get_pixel(5, 3).0, [10, 20, 30]);
            assert_eq!(p.thumb.bgra[..4], [30, 20, 10, 255]);
        }
    }

    #[test]
    fn the_small_copy_is_small() {
        let p = prepare(file(4000, 1000, ImageFormat::Png)).expect("png");
        assert_eq!((p.width, p.height), (4000, 1000));
        assert_eq!((p.thumb.width, p.thumb.height), (480, 120));
        assert_eq!(p.thumb.bgra.len(), 480 * 120 * 4);
    }

    #[test]
    fn a_bitmap_without_a_real_alpha_stays_visible() {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 0]))
            .write_to(&mut out, ImageFormat::Tiff)
            .expect("encode");
        let p = prepare(out.into_inner()).expect("tiff");
        let back = image::load_from_memory(&p.bytes).expect("png").into_rgba8();
        assert_eq!(back.get_pixel(0, 0).0, [1, 2, 3, 255]);
    }

    #[test]
    fn bombs_and_rubbish_are_refused() {
        let mut bomb = file(1, 1, ImageFormat::Bmp);
        bomb[18..22].copy_from_slice(&19_000u32.to_le_bytes());
        bomb[22..26].copy_from_slice(&19_000u32.to_le_bytes());
        assert_eq!(prepare(bomb).err(), Some(Refused::TooLarge));
        let png = file(9, 9, ImageFormat::Png);
        assert_eq!(
            prepare(png[..png.len() / 2].to_vec()).err(),
            Some(Refused::Unreadable)
        );
        assert_eq!(prepare(b"<svg/>".to_vec()).err(), Some(Refused::Unreadable));
        assert_eq!(prepare(Vec::new()).err(), Some(Refused::Unreadable));
        assert_eq!(
            prepare(vec![0; MAX_CLIPBOARD + 1]).err(),
            Some(Refused::TooLarge)
        );
    }
}
