//! The Tight encoding (rfbproto.rst "Tight Encoding"), as TurboVNC, TigerVNC and TightVNC send it: a solid fill, a JPEG
//! picture, or pixels through one of four zlib streams that live as long as the connection.
//!
//! A pixel here is R, G, B, the other way round than in the encodings with 32-bit pixels. A rectangle is at most
//! [`MAX_WIDTH`] wide (the encoding's own rule), so every row fits a fixed buffer; only a JPEG picture is collected whole,
//! at most 4 MiB (its length has 22 bits), and its size must be the rectangle's before a pixel of it is decoded.

use super::{Canvas, DecodeError, Decoder, Progress, Rect, State, ZBUF};
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// The widest Tight rectangle.
pub const MAX_WIDTH: u16 = 2048;
/// The largest JPEG picture in pixels; servers send 65,536 at most. It bounds the memory one picture can take.
const MAX_JPEG_AREA: u64 = 1 << 22;
/// What a picture's two buffers may keep until the next one: enough for the usual 65,536 pixels.
const KEPT: usize = 1 << 20;
/// Data shorter than this comes uncompressed and without a length.
const SMALL: usize = 12;
/// One row of the widest rectangle.
const ROW: usize = MAX_WIDTH as usize * 3;

const _: () = assert!(ZBUF >= 2 * ROW);

/// What a decoder that asked for Tight keeps from rectangle to rectangle.
pub(super) struct Tight {
    streams: [Box<InflateState>; 4],
    palette: [[u8; 3]; 256],
    /// The row above, for the gradient filter.
    above: Box<[u8; ROW]>,
    jpeg: Vec<u8>,
    rgba: Vec<u8>,
}

impl Tight {
    pub(super) fn new() -> Box<Tight> {
        Box::new(Tight {
            streams: std::array::from_fn(|_| InflateState::new_boxed(DataFormat::Zlib)),
            palette: [[0; 3]; 256],
            above: Box::new([0; ROW]),
            jpeg: Vec::new(),
            rgba: Vec::new(),
        })
    }
}

/// How the rows of a rectangle are made of its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    Copy,
    /// 2 to 256 colours.
    Palette {
        colours: u16,
    },
    Gradient,
}

impl Filter {
    fn row_bytes(self, width: u16) -> usize {
        let w = usize::from(width);
        match self {
            Filter::Copy | Filter::Gradient => w.saturating_mul(3),
            Filter::Palette { colours: 2 } => w.div_ceil(8),
            Filter::Palette { .. } => w,
        }
    }
}

/// What a length belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Of {
    Jpeg,
    Zlib { stream: u8, filter: Filter },
}

/// Where a Tight rectangle is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Control,
    Fill,
    Filter {
        stream: u8,
    },
    PaletteSize {
        stream: u8,
    },
    Palette {
        stream: u8,
        colours: u16,
    },
    /// Fewer than [`SMALL`] bytes, uncompressed.
    Small {
        filter: Filter,
    },
    /// The next byte of a length: `shift` bits of `len` are there.
    Len {
        of: Of,
        shift: u8,
        len: u32,
    },
    Zlib {
        stream: u8,
        filter: Filter,
        rest: u32,
        row: u16,
    },
    Jpeg {
        rest: u32,
    },
}

impl Decoder {
    pub(super) fn tight_start(&mut self, r: Rect, left: u16) -> Result<(), DecodeError> {
        if r.width > MAX_WIDTH {
            return Err(DecodeError::TightTooWide(r.width));
        }
        self.tight_expect(r, left, Part::Control, 1);
        Ok(())
    }

    fn tight_expect(&mut self, r: Rect, left: u16, part: Part, need: usize) {
        self.expect(State::Tight { r, left, part }, need);
    }

    /// A fixed-size piece of a Tight rectangle is in `buf`.
    pub(super) fn tight_piece(
        &mut self,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        part: Part,
    ) -> Result<Progress, DecodeError> {
        let m = self.msg();
        let first = m.first().copied().unwrap_or(0);
        match part {
            Part::Control => {
                let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
                for (i, s) in tight.streams.iter_mut().enumerate() {
                    if first & (1u8 << (i & 3)) != 0 {
                        s.reset(DataFormat::Zlib);
                    }
                }
                let kind = first >> 4;
                match kind {
                    0b1000 => self.tight_expect(r, left, Part::Fill, 3),
                    0b1001 if r.area() > MAX_JPEG_AREA => return Err(DecodeError::TightJpeg),
                    0b1001 => self.length(r, left, Of::Jpeg),
                    // Basic compression: bits 0 and 1 name the stream, bit 2 says that a filter is named.
                    0..=7 => {
                        let stream = kind & 3;
                        if kind & 4 != 0 {
                            self.tight_expect(r, left, Part::Filter { stream }, 1);
                        } else {
                            self.pixels(r, left, stream, Filter::Copy);
                        }
                    }
                    other => return Err(DecodeError::TightControl(other)),
                }
            }
            Part::Fill => {
                let px = bgr(m);
                self.spend(r.area())?;
                canvas.fill(r, px)?;
                self.state = State::RectDone { r, left };
            }
            Part::Filter { stream } => match first {
                0 => self.pixels(r, left, stream, Filter::Copy),
                1 => self.tight_expect(r, left, Part::PaletteSize { stream }, 1),
                2 => self.pixels(r, left, stream, Filter::Gradient),
                other => return Err(DecodeError::TightFilter(other)),
            },
            Part::PaletteSize { stream } => {
                let colours = u16::from(first).saturating_add(1);
                if colours < 2 {
                    return Err(DecodeError::TightPalette);
                }
                let need = usize::from(colours).saturating_mul(3);
                self.tight_expect(r, left, Part::Palette { stream, colours }, need);
            }
            Part::Palette { stream, colours } => {
                let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
                let (colour, _) = self.buf.get(..self.need).unwrap_or(&[]).as_chunks::<3>();
                for (slot, px) in tight.palette.iter_mut().zip(colour) {
                    *slot = bgr(px);
                }
                self.pixels(r, left, stream, Filter::Palette { colours });
            }
            Part::Small { filter } => {
                self.spend(r.area())?;
                let row = filter.row_bytes(r.width);
                let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
                tight.above.fill(0);
                for (i, y) in super::rows(r).enumerate() {
                    let from = i.saturating_mul(row);
                    let src = self
                        .buf
                        .get(from..from.saturating_add(row))
                        .ok_or(DecodeError::Internal)?;
                    tight.row(filter, src, canvas.row(r.x, y, r.width)?)?;
                }
                self.state = State::RectDone { r, left };
            }
            Part::Len { of, shift, len } => {
                let last = shift >= 14;
                let bits = if last { first } else { first & 0x7f };
                let len = len | (u32::from(bits) << (shift & 31));
                if !last && first & 0x80 != 0 {
                    let shift = shift.saturating_add(7);
                    self.tight_expect(r, left, Part::Len { of, shift, len }, 1);
                    return Ok(Progress::More);
                }
                self.spend(r.area())?;
                let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
                let part = match of {
                    Of::Jpeg => {
                        tight.jpeg.clear();
                        Part::Jpeg { rest: len }
                    }
                    Of::Zlib { stream, filter } => {
                        tight.above.fill(0);
                        self.zstart = 0;
                        self.zend = 0;
                        Part::Zlib {
                            stream,
                            filter,
                            rest: len,
                            row: 0,
                        }
                    }
                };
                self.state = State::Tight { r, left, part };
            }
            Part::Zlib { .. } | Part::Jpeg { .. } => return Err(DecodeError::Internal),
        }
        Ok(Progress::More)
    }

    fn length(&mut self, r: Rect, left: u16, of: Of) {
        let part = Part::Len {
            of,
            shift: 0,
            len: 0,
        };
        self.tight_expect(r, left, part, 1);
    }

    fn pixels(&mut self, r: Rect, left: u16, stream: u8, filter: Filter) {
        let all = filter
            .row_bytes(r.width)
            .saturating_mul(usize::from(r.height));
        if all < SMALL {
            self.tight_expect(r, left, Part::Small { filter }, all);
        } else {
            self.length(r, left, Of::Zlib { stream, filter });
        }
    }

    /// Collects a JPEG picture, then draws it.
    pub(super) fn tight_jpeg(
        &mut self,
        data: &[u8],
        c: &mut usize,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        rest: u32,
    ) -> Result<Progress, DecodeError> {
        let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
        let avail = data.len().saturating_sub(*c);
        let take = usize::try_from(rest).unwrap_or(usize::MAX).min(avail);
        let end = c.checked_add(take).ok_or(DecodeError::Internal)?;
        let piece = data.get(*c..end).ok_or(DecodeError::Internal)?;
        tight.jpeg.extend_from_slice(piece);
        *c = end;
        let rest = rest.saturating_sub(u32::try_from(take).map_err(|_| DecodeError::Internal)?);
        if rest > 0 {
            let part = Part::Jpeg { rest };
            self.state = State::Tight { r, left, part };
            return Ok(Progress::Wait);
        }
        tight.picture(r)?;
        let (rgba, _) = tight.rgba.as_chunks::<4>();
        let mut from = rgba.chunks_exact(usize::from(r.width).max(1));
        for y in super::rows(r) {
            let src = from.next().ok_or(DecodeError::TightJpeg)?;
            let (dst, _) = canvas.row(r.x, y, r.width)?.as_chunks_mut::<4>();
            for (d, s) in dst.iter_mut().zip(src) {
                *d = [s[2], s[1], s[0], 255];
            }
        }
        for buf in [&mut tight.jpeg, &mut tight.rgba] {
            if buf.capacity() > KEPT {
                *buf = Vec::new();
            }
        }
        self.state = State::RectDone { r, left };
        Ok(Progress::More)
    }

    /// Inflates and draws row by row, as [`Decoder::zrle`](super::Decoder) does with tiles.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tight_zlib(
        &mut self,
        data: &[u8],
        c: &mut usize,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        stream: u8,
        filter: Filter,
        mut rest: u32,
        mut row: u16,
    ) -> Result<Progress, DecodeError> {
        let bytes = filter.row_bytes(r.width);
        let mut broken = false;
        loop {
            let tight = self.tight.as_mut().ok_or(DecodeError::Internal)?;
            while row < r.height {
                let end = self.zstart.saturating_add(bytes);
                if end > self.zend {
                    break;
                }
                let src = self
                    .zbuf
                    .get(self.zstart..end)
                    .ok_or(DecodeError::Internal)?;
                let y = r.y.checked_add(row).ok_or(DecodeError::Internal)?;
                tight.row(filter, src, canvas.row(r.x, y, r.width)?)?;
                self.zstart = end;
                row = row.saturating_add(1);
            }
            let done = row >= r.height;
            if done && self.zstart < self.zend {
                return Err(DecodeError::TightTrailingData);
            }
            if broken {
                return Err(DecodeError::Inflate);
            }
            if self.zstart > 0 {
                self.zbuf.copy_within(self.zstart..self.zend, 0);
                self.zend = self.zend.saturating_sub(self.zstart);
                self.zstart = 0;
            }
            let avail = data.len().saturating_sub(*c);
            let take = usize::try_from(rest).unwrap_or(usize::MAX).min(avail);
            let input = data
                .get(*c..c.saturating_add(take))
                .ok_or(DecodeError::Internal)?;
            let out = self
                .zbuf
                .get_mut(self.zend..)
                .ok_or(DecodeError::Internal)?;
            let state = tight
                .streams
                .get_mut(usize::from(stream))
                .ok_or(DecodeError::Internal)?;
            let res = inflate(state, input, out, MZFlush::None);
            broken = !matches!(res.status, Ok(MZStatus::Ok) | Err(MZError::Buf));
            *c = c
                .checked_add(res.bytes_consumed)
                .ok_or(DecodeError::Internal)?;
            rest = rest
                .checked_sub(u32::try_from(res.bytes_consumed).map_err(|_| DecodeError::Internal)?)
                .ok_or(DecodeError::Internal)?;
            self.zend = self
                .zend
                .checked_add(res.bytes_written)
                .ok_or(DecodeError::Internal)?;
            if broken || res.bytes_consumed > 0 || res.bytes_written > 0 {
                continue;
            }
            if rest == 0 {
                if !done {
                    return Err(DecodeError::TightTruncated);
                }
                self.state = State::RectDone { r, left };
                return Ok(Progress::More);
            }
            if *c >= data.len() {
                let part = Part::Zlib {
                    stream,
                    filter,
                    rest,
                    row,
                };
                self.state = State::Tight { r, left, part };
                return Ok(Progress::Wait);
            }
            return Err(DecodeError::Inflate);
        }
    }
}

impl Tight {
    /// One row of `src` into BGRA pixels.
    fn row(&mut self, filter: Filter, src: &[u8], dst: &mut [u8]) -> Result<(), DecodeError> {
        let (dst, _) = dst.as_chunks_mut::<4>();
        match filter {
            Filter::Copy => {
                let (src, _) = src.as_chunks::<3>();
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = [s[2], s[1], s[0], 255];
                }
            }
            Filter::Palette { colours } => {
                for (i, d) in dst.iter_mut().enumerate() {
                    let index = if colours == 2 {
                        let byte = src.get(i >> 3).copied().unwrap_or(0);
                        (byte >> ((i & 7) ^ 7)) & 1
                    } else {
                        src.get(i).copied().unwrap_or(0)
                    };
                    if u16::from(index) >= colours {
                        return Err(DecodeError::TightPalette);
                    }
                    let [b, g, r] = self.palette[usize::from(index)];
                    *d = [b, g, r, 255];
                }
            }
            Filter::Gradient => {
                let (src, _) = src.as_chunks::<3>();
                let (above, _) = self.above.as_chunks_mut::<3>();
                let (mut before, mut corner) = ([0u8; 3], [0u8; 3]);
                for ((d, s), up) in dst.iter_mut().zip(src).zip(above) {
                    let mut px = [0u8; 3];
                    for (i, p) in px.iter_mut().enumerate() {
                        let guess = i16::from(before[i])
                            .saturating_add(i16::from(up[i]))
                            .saturating_sub(i16::from(corner[i]))
                            .clamp(0, 255) as u8;
                        *p = s[i].wrapping_add(guess);
                    }
                    corner = std::mem::replace(up, px);
                    before = px;
                    *d = [px[2], px[1], px[0], 255];
                }
            }
        }
        Ok(())
    }

    /// Decodes the collected picture into `rgba`. It must be exactly as large as its rectangle, which is checked before
    /// memory for it is taken.
    fn picture(&mut self, r: Rect) -> Result<(), DecodeError> {
        let bad = DecodeError::TightJpeg;
        let options = DecoderOptions::default()
            .jpeg_set_out_colorspace(ColorSpace::RGBA)
            .set_max_width(usize::from(r.width))
            .set_max_height(usize::from(r.height));
        let mut d = JpegDecoder::new_with_options(ZCursor::new(self.jpeg.as_slice()), options);
        d.decode_headers().map_err(|_| bad)?;
        let info = d.info().ok_or(bad)?;
        if (info.width, info.height) != (r.width, r.height) {
            return Err(bad);
        }
        let need = usize::from(r.width)
            .checked_mul(usize::from(r.height))
            .and_then(|p| p.checked_mul(4))
            .ok_or(bad)?;
        if d.output_buffer_size() != Some(need) {
            return Err(bad);
        }
        self.rgba.resize(need, 0);
        d.decode_into(&mut self.rgba).map_err(|_| bad)
    }
}

/// R, G, B on the wire as B, G, R.
fn bgr(b: &[u8]) -> [u8; 3] {
    match b.get(..3) {
        Some(&[r, g, b]) => [b, g, r],
        _ => [0; 3],
    }
}
