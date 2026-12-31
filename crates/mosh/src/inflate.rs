//! Unpacks an instruction (one zlib stream each, W 3) into one reused buffer, never more than [`MAX_INFLATED`]; packs
//! ours without compressing.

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
            while !piece.is_empty() {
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
                len += made;
                match status {
                    Status::Done => ended = true,
                    Status::NeedsMoreInput if piece.is_empty() => {}
                    Status::HasMoreOutput if self.out.len() < MAX_INFLATED => {
                        let larger = (self.out.len() * 2).clamp(FIRST_BUFFER, MAX_INFLATED);
                        self.out.resize(larger, 0);
                    }
                    _ => return Err(Bad),
                }
            }
        }
        if !ended {
            // Output may be waiting although the input is used up.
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
        a = (a + u32::from(*c)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
}

#[cfg(test)]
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
