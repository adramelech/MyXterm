//! The kitty graphics protocol, as far as "show this picture here" goes: pixels or a PNG inside the escape codes.
//! A picture named by a file, a temporary file or shared memory is refused: the name would come from the server and
//! the file from this computer. Moving pictures, pictures beneath text and Unicode placeholders are answered with an
//! error, so that a program falls back. <https://sw.kovidgoyal.net/kitty/graphics-protocol/>

use super::{Budget, MAX_BYTES, Pixels};
use base64::Engine as _;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// The keys of one escape code. Letters that aren't known are left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Keys {
    pub action: u8,
    pub quiet: u32,
    pub id: u32,
    pub number: u32,
    pub placement: u32,
    pub cols: u32,
    pub rows: u32,
    /// `C=1`: the cursor stays.
    pub stay: bool,
    pub delete: u8,
    more: bool,
    medium: u8,
    format: u32,
    zlib: bool,
    width: u32,
    height: u32,
    /// Something that would show another picture than asked for if it were left out.
    beyond: bool,
}

impl Default for Keys {
    fn default() -> Keys {
        Keys {
            action: b't',
            quiet: 0,
            id: 0,
            number: 0,
            placement: 0,
            cols: 0,
            rows: 0,
            stay: false,
            delete: b'a',
            more: false,
            medium: b'd',
            format: 32,
            zlib: false,
            width: 0,
            height: 0,
            beyond: false,
        }
    }
}

impl Keys {
    fn read(text: &[u8]) -> Keys {
        let mut k = Keys::default();
        for pair in text.split(|b| *b == b',') {
            let [key, b'=', value @ ..] = pair else {
                continue;
            };
            let letter = value.first().copied().unwrap_or(0);
            let number = std::str::from_utf8(value)
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            match key {
                b'a' => k.action = letter,
                b'q' => k.quiet = number,
                b'i' => k.id = number,
                b'I' => k.number = number,
                b'p' => k.placement = number,
                b'c' => k.cols = number,
                b'r' => k.rows = number,
                b'C' => k.stay = number == 1,
                b'd' => k.delete = letter,
                b'm' => k.more = number == 1,
                b't' => k.medium = letter,
                b'f' => k.format = number,
                b'o' => {
                    k.zlib = letter == b'z';
                    k.beyond |= !k.zlib;
                }
                b's' => k.width = number,
                b'v' => k.height = number,
                // A part of the picture, a placeholder, a place relative to another picture.
                b'x' | b'y' | b'w' | b'h' | b'U' | b'P' => k.beyond |= number != 0,
                _ => {}
            }
        }
        k
    }
}

/// What a finished escape code asks for.
#[derive(Debug)]
pub(super) enum Ask {
    /// Keep the pixels, and with `a=T` show them.
    Picture(Keys, Result<Pixels, &'static str>),
    /// Show a kept one.
    Show(Keys),
    Delete(Keys),
    Refused(Keys, &'static str),
}

/// Pictures come in parts; one is open at a time.
#[derive(Default)]
pub(super) struct Kitty {
    open: Option<(Keys, Vec<u8>)>,
    /// The escape code being read.
    head: Vec<u8>,
    in_body: bool,
    body: Vec<u8>,
    too_long: bool,
}

/// An escape code's keys, and its part of the picture as kitty's documentation limits it, with room to spare.
const MAX_HEAD: usize = 512;
const MAX_PART: usize = 1 << 20;

impl Kitty {
    pub fn begin(&mut self) {
        self.head.clear();
        self.body.clear();
        (self.in_body, self.too_long) = (false, false);
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        if !self.in_body {
            let end = bytes.iter().position(|b| *b == b';');
            let head = &bytes[..end.unwrap_or(bytes.len())];
            self.too_long |= self.head.len() + head.len() > MAX_HEAD;
            if !self.too_long {
                self.head.extend_from_slice(head);
            }
            let Some(end) = end else { return };
            self.in_body = true;
            bytes = &bytes[end + 1..];
        }
        self.too_long |= self.body.len() + bytes.len() > MAX_PART;
        if !self.too_long {
            self.body.extend_from_slice(bytes);
        }
    }

    /// The escape code ended. `None`: more is to come, or it says nothing.
    pub fn finish(&mut self, budget: &mut Budget) -> Option<Ask> {
        let keys = Keys::read(&self.head);
        // A later part has no keys of its own but `m` and `q`.
        let (first, mut data) = match self.open.take() {
            Some(open) if keys.action == b't' && (keys.id, keys.width) == (0, 0) => open,
            _ => (keys, Vec::new()),
        };
        if self.too_long {
            self.begin();
            return Some(Ask::Refused(first, "EFBIG:too long"));
        }
        match first.action {
            b't' | b'T' | b'q' => {}
            b'p' if first.beyond => return Some(Ask::Refused(first, "ENOTSUP:not supported")),
            b'p' => return Some(Ask::Show(first)),
            b'd' => return Some(Ask::Delete(first)),
            _ => return Some(Ask::Refused(first, "ENOTSUP:not supported")),
        }
        if first.medium != b'd' {
            return Some(Ask::Refused(
                first,
                "EACCES:only pictures sent in the escape codes",
            ));
        }
        if first.beyond || !matches!(first.format, 24 | 32 | 100) {
            return Some(Ask::Refused(first, "ENOTSUP:not supported"));
        }
        let room = MAX_BYTES.saturating_sub(data.len());
        if self.body.len() / 4 * 3 > room {
            return Some(Ask::Refused(first, "EFBIG:too large"));
        }
        if BASE64.decode_vec(&self.body, &mut data).is_err() {
            return Some(Ask::Refused(first, "EINVAL:not base64"));
        }
        if keys.more {
            self.open = Some((first, data));
            return None;
        }
        Some(Ask::Picture(first, pixels(&first, data, budget)))
    }

    pub fn forget(&mut self) {
        *self = Kitty::default();
    }
}

fn pixels(k: &Keys, data: Vec<u8>, budget: &mut Budget) -> Result<Pixels, &'static str> {
    if k.format == 100 {
        return png(&data, budget);
    }
    let (w, h) = (k.width as usize, k.height as usize);
    let dots = w.checked_mul(h).filter(|n| *n > 0 && Pixels::fits(*n));
    let dots = dots.ok_or("EINVAL:size")?;
    if !budget.take(dots) {
        return Err("EAGAIN:too much at once");
    }
    let each = if k.format == 24 { 3 } else { 4 };
    let data = if k.zlib {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&data, dots * each)
            .map_err(|_| "EINVAL:not zlib, or more than its size")?
    } else {
        data
    };
    if data.len() < dots * each {
        return Err("ENODATA:less than its size");
    }
    let mut bgra = Vec::with_capacity(dots * 4);
    for p in data.chunks_exact(each).take(dots) {
        bgra.extend_from_slice(&[p[2], p[1], p[0], p.get(3).copied().unwrap_or(255)]);
    }
    Pixels::new(w, h, bgra).ok_or("EINVAL:size")
}

fn png(data: &[u8], budget: &mut Budget) -> Result<Pixels, &'static str> {
    const BAD: &str = "EBADPNG:not a PNG picture";
    let limits = png::Limits {
        bytes: super::MAX_DOTS * 4 + (1 << 20),
    };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(data), limits);
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().map_err(|_| BAD)?;
    let (w, h) = (reader.info().width as usize, reader.info().height as usize);
    let dots = w.checked_mul(h).filter(|n| Pixels::fits(*n));
    let dots = dots.ok_or("EFBIG:too large")?;
    if !budget.take(dots) {
        return Err("EAGAIN:too much at once");
    }
    let mut out = vec![0; reader.output_buffer_size().ok_or(BAD)?];
    let info = reader.next_frame(&mut out).map_err(|_| BAD)?;
    let out = &out[..info.buffer_size()];
    let bgra: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => (out.as_chunks::<4>().0.iter())
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        png::ColorType::GrayscaleAlpha => (out.as_chunks::<2>().0.iter())
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        _ => return Err(BAD),
    };
    Pixels::new(w, h, bgra).ok_or(BAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(k: &mut Kitty, s: &str) -> Option<Ask> {
        k.begin();
        for part in s.as_bytes().chunks(5) {
            k.feed(part);
        }
        k.finish(&mut Budget::full())
    }

    fn b64(b: &[u8]) -> String {
        BASE64.encode(b)
    }

    fn got(a: Option<Ask>) -> Result<(usize, usize, Vec<u8>), &'static str> {
        match a {
            Some(Ask::Picture(_, p)) => p.map(|p| (p.width, p.height, p.bgra)),
            Some(Ask::Refused(_, why)) => Err(why),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pixels_whole_in_parts_and_packed() {
        let mut k = Kitty::default();
        let two = [1, 2, 3, 4, 5, 6];
        let want = Ok((2, 1, vec![3, 2, 1, 255, 6, 5, 4, 255]));
        let whole = format!("a=T,f=24,s=2,v=1;{}", b64(&two));
        assert_eq!(got(send(&mut k, &whole)), want);
        assert!(
            send(
                &mut k,
                &format!("a=T,f=24,s=2,v=1,i=7,m=1;{}", b64(&two[..3]))
            )
            .is_none()
        );
        let Some(Ask::Picture(keys, p)) = send(&mut k, &format!("m=0;{}", b64(&two[3..]))) else {
            panic!()
        };
        assert_eq!((keys.id, keys.action, p.is_ok()), (7, b'T', true));
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&two, 6);
        let packed = format!("f=24,s=2,v=1,o=z;{}", b64(&packed));
        assert_eq!(got(send(&mut k, &packed)), want);
    }

    #[test]
    fn a_png() {
        let mut file = Vec::new();
        let mut e = png::Encoder::new(&mut file, 1, 2);
        e.set_color(png::ColorType::Rgb);
        e.write_header()
            .unwrap()
            .write_image_data(&[9, 8, 7, 6, 5, 4])
            .unwrap();
        let mut k = Kitty::default();
        assert_eq!(
            got(send(&mut k, &format!("f=100;{}", b64(&file)))),
            Ok((1, 2, vec![7, 8, 9, 255, 4, 5, 6, 255]))
        );
        file.truncate(40);
        assert!(got(send(&mut k, &format!("f=100;{}", b64(&file)))).is_err());
    }

    /// A server names no file of this computer.
    #[test]
    fn only_what_is_in_the_escape_codes() {
        let mut k = Kitty::default();
        for t in ["f", "t", "s", "x"] {
            let ask = send(&mut k, &format!("a=T,f=100,t={t};{}", b64(b"/etc/passwd")));
            assert!(got(ask).unwrap_err().starts_with("EACCES"), "{t}");
        }
        for more in ["U=1", "x=4", "P=2", "o=q"] {
            let ask = send(&mut k, &format!("a=T,f=24,s=1,v=1,{more};AAAA"));
            assert!(got(ask).unwrap_err().starts_with("ENOTSUP"), "{more}");
        }
        assert!(
            got(send(&mut k, "a=f,i=1;AAAA"))
                .unwrap_err()
                .starts_with("ENOTSUP")
        );
    }

    #[test]
    fn more_than_it_says_and_less() {
        let mut k = Kitty::default();
        for bad in [
            "s=1,v=1;AAAA".to_string(),
            "s=0,v=9;AAAA".into(),
            "s=4294967295,v=4294967295;AAAA".into(),
            "s=4096,v=4097;AAAA".into(),
            "s=1,v=1;%%%%".into(),
            // A bomb: a megabyte in a few bytes for a picture of one dot.
            format!(
                "s=1,v=1,o=z;{}",
                b64(&miniz_oxide::deflate::compress_to_vec_zlib(
                    &vec![0; 1 << 20],
                    9
                ))
            ),
        ] {
            assert!(got(send(&mut k, &bad)).is_err(), "{bad}");
        }
        k.begin();
        for _ in 0..40 {
            k.feed(&[b'A'; 65_536]);
        }
        assert!(k.head.len() <= MAX_HEAD, "keys without an end");
        assert!(matches!(
            k.finish(&mut Budget::full()),
            Some(Ask::Refused(..))
        ));
        // Parts without an end.
        let part = "A".repeat(MAX_PART - 100);
        let mut refused = false;
        for _ in 0..40 {
            refused |= matches!(send(&mut k, &format!("m=1;{part}")), Some(Ask::Refused(..)));
            let held = k.open.as_ref().map_or(0, |o| o.1.len());
            assert!(held <= MAX_BYTES + 4);
        }
        assert!(refused);
    }
}
