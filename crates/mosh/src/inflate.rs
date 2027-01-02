//! Unpacks an instruction (one zlib stream each, W 3) into one reused buffer, never more than [`MAX_INFLATED`]; packs
//! ours without compressing.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::limits::{KEEP_BUFFER, MAX_INFLATED};
use miniz_oxide::inflate::TINFLStatus as Status;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags as flag};

const FIRST_BUFFER: usize = 16 * 1024;

#[derive(Default)]
pub(crate) struct Inflater {
    state: Box<DecompressorOxide>,
    out: Vec<u8>,
}

/// Not one whole zlib stream, or too large.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bad;

impl Inflater {
    pub(crate) fn run<'a>(&mut self, pieces: impl Iterator<Item = &'a [u8]>) -> Result<&[u8], Bad> {
        if self.out.len() > KEEP_BUFFER {
            self.out = Vec::new();
        }
        self.state.init();
        let mut len = 0;
        let mut ended = false;
        for mut piece in pieces {
            // Output may still wait for room when the input is used up, so that alone doesn't end the loop: then every
            // stream that is whole and not too large comes to its end.
            let mut full = false;
            while !piece.is_empty() || full {
                if ended {
                    return Err(Bad);
                }
                let flags = flag::TINFL_FLAG_PARSE_ZLIB_HEADER
                    | flag::TINFL_FLAG_COMPUTE_ADLER32
                    | flag::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
                    | flag::TINFL_FLAG_HAS_MORE_INPUT;
                let (status, used, made) =
                    decompress(&mut self.state, piece, &mut self.out, len, flags);
                piece = piece.get(used..).ok_or(Bad)?;
                len = len.checked_add(made).ok_or(Bad)?;
                full = status == Status::HasMoreOutput;
                match status {
                    Status::Done => ended = true,
                    Status::NeedsMoreInput if piece.is_empty() => {}
                    Status::HasMoreOutput if self.out.len() < MAX_INFLATED => {
                        let larger = self
                            .out
                            .len()
                            .saturating_mul(2)
                            .clamp(FIRST_BUFFER, MAX_INFLATED);
                        self.out.resize(larger, 0);
                    }
                    _ => return Err(Bad),
                }
            }
        }
        if !ended {
            return Err(Bad);
        }
        self.out.get(..len).ok_or(Bad)
    }
}

/// `text` as a zlib stream of stored blocks: nothing is compressed, so the length says nothing about what was typed.
pub(crate) fn store(text: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&[0x78, 0x01]);
    let mut blocks = text.chunks(0xffff).peekable();
    if text.is_empty() {
        out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(b) = blocks.next() {
        let n = b.len() as u16;
        out.push(u8::from(blocks.peek().is_none()));
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(!n).to_le_bytes());
        out.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for c in text {
        a = a.wrapping_add(u32::from(*c)) % 65_521;
        b = b.wrapping_add(a) % 65_521;
    }
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec_zlib;

    #[test]
    fn stored_and_compressed() {
        let mut i = Inflater::default();
        for n in [0, 1, 100, 65_535, 65_536, 200_000] {
            let text: Vec<u8> = (0..n).map(|i| (i * 7 / 3) as u8).collect();
            let mut ours = Vec::new();
            store(&text, &mut ours);
            for z in [
                ours,
                compress_to_vec_zlib(&text, 6),
                compress_to_vec_zlib(&text, 1),
            ] {
                assert_eq!(i.run([&z[..]].into_iter()), Ok(&text[..]));
                assert_eq!(i.run(z.chunks(1)), Ok(&text[..]));
                assert_eq!(i.run(z.chunks(977)), Ok(&text[..]));
                assert_eq!(i.run([&z[..z.len() - 1]].into_iter()), Err(Bad), "cut off");
                assert_eq!(
                    i.run([&z[..], b"x"].into_iter()),
                    Err(Bad),
                    "something after the end"
                );
            }
        }
        let mut z = compress_to_vec_zlib(b"hello", 6);
        let end = z.len() - 1;
        z[end] ^= 1;
        assert_eq!(i.run([&z[..]].into_iter()), Err(Bad), "wrong checksum");
        assert_eq!(i.run(std::iter::empty()), Err(Bad));
    }

    /// Every level, and lengths around each growth of the buffer, cut in every place: what is whole is never refused.
    #[test]
    fn a_whole_stream_is_never_refused() {
        let mut i = Inflater::default();
        for (at, seed) in [0, 1, FIRST_BUFFER, 2 * FIRST_BUFFER, 4 * FIRST_BUFFER]
            .into_iter()
            .zip(1u32..)
        {
            for n in at.saturating_sub(3)..at + 4 {
                let mut r = seed;
                let mut mixed = |i: usize| {
                    r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    if i % 97 < 60 { b'a' } else { (r >> 24) as u8 }
                };
                let text: Vec<u8> = (0..n).map(&mut mixed).collect();
                for level in 0..=10 {
                    let z = compress_to_vec_zlib(&text, level);
                    let tail = z.len().saturating_sub(12)..=z.len();
                    for cut in tail.chain([1, 2, z.len() / 2]) {
                        let (a, b) = z.split_at(cut.min(z.len()));
                        // A new one too: its buffer grows during the stream.
                        for i in [&mut i, &mut Inflater::default()] {
                            assert_eq!(
                                i.run([a, b].into_iter()),
                                Ok(&text[..]),
                                "{n} {level} {cut}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Streams of zlib itself (`tests/write_zlib.py` wrote them): levels 0 to 9, windows of 2^9 to 2^15, three strategies.
    #[test]
    fn streams_of_zlib_itself() {
        let mut all: &[u8] = include_bytes!("../tests/zlib.bin");
        let mut take = |n: usize| {
            let (a, b) = all.split_at(n);
            all = b;
            a
        };
        let mut streams = 0;
        loop {
            let head = take(8);
            let (n, len) = head.split_at(4);
            let n = u32::from_be_bytes(n.try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(len.try_into().unwrap()) as usize;
            if len == 0 {
                break;
            }
            let z = take(len);
            let text: Vec<u8> = (0..n).map(|i| (i % 17) as u8).collect();
            for size in [z.len(), 1, 1_190] {
                let out = Inflater::default().run(z.chunks(size)).map(<[u8]>::to_vec);
                assert!(out.as_deref() == Ok(&text[..]), "{streams}: {n} bytes");
            }
            streams += 1;
        }
        assert_eq!(streams, 10 * 7 * 3 * 4);
    }

    #[test]
    fn a_bomb_stops_at_the_bound() {
        let mut i = Inflater::default();
        let fits = compress_to_vec_zlib(&vec![0; MAX_INFLATED], 9);
        assert!(
            i.run([&fits[..]].into_iter())
                .is_ok_and(|t| t.len() == MAX_INFLATED)
        );
        let bomb = compress_to_vec_zlib(&vec![0; MAX_INFLATED + 1], 9);
        assert_eq!(i.run([&bomb[..]].into_iter()), Err(Bad));
        assert!(i.out.len() <= MAX_INFLATED);
        let small = compress_to_vec_zlib(b"x", 6);
        assert_eq!(i.run([&small[..]].into_iter()), Ok(&b"x"[..]));
        assert!(i.out.len() <= KEEP_BUFFER, "the large buffer is given back");
    }
}
