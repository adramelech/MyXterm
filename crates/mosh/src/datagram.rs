//! What an opened datagram holds: two times, then one piece of an instruction (W 2, W 3).

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

/// "No time": 65535. A real 65535 is never sent (W 2).
const NONE: u16 = u16::MAX;
const LAST: u16 = 1 << 15;
/// Bytes before the piece.
pub(crate) const HEAD: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Head {
    /// The sender's clock, low 16 bits of milliseconds.
    pub time: Option<u16>,
    /// The time we sent last, plus how long the other side kept it.
    pub reply: Option<u16>,
    /// Every instruction sent has its own, only going up.
    pub id: u64,
    pub piece: u16,
    pub last: bool,
}

impl Head {
    pub(crate) fn read(plain: &[u8]) -> Option<(Head, &[u8])> {
        let (time, rest) = plain.split_first_chunk::<2>()?;
        let (reply, rest) = rest.split_first_chunk::<2>()?;
        let (id, rest) = rest.split_first_chunk::<8>()?;
        let (piece, body) = rest.split_first_chunk::<2>()?;
        let some = |b: &[u8; 2]| Some(u16::from_be_bytes(*b)).filter(|t| *t != NONE);
        let piece = u16::from_be_bytes(*piece);
        let head = Head {
            time: some(time),
            reply: some(reply),
            id: u64::from_be_bytes(*id),
            piece: piece & !LAST,
            last: piece & LAST != 0,
        };
        Some((head, body))
    }

    pub(crate) fn write(&self) -> [u8; HEAD] {
        let time = |t: Option<u16>| {
            t.map_or(NONE, |t| t.min(NONE.saturating_sub(1)))
                .to_be_bytes()
        };
        let ([a, b], [c, d]) = (time(self.time), time(self.reply));
        let [e, f, g, h, i, j, k, l] = self.id.to_be_bytes();
        let piece = self.piece & !LAST | if self.last { LAST } else { 0 };
        let [m, n] = piece.to_be_bytes();
        [a, b, c, d, e, f, g, h, i, j, k, l, m, n]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for (time, reply, piece, last) in [
            (Some(0), None, 0, true),
            (None, Some(65_534), 32_767, false),
            (Some(258), Some(1), 5, true),
        ] {
            let h = Head {
                time,
                reply,
                id: 1 << 40,
                piece,
                last,
            };
            let mut b = h.write().to_vec();
            b.extend(b"body");
            assert_eq!(Head::read(&b), Some((h, &b"body"[..])));
        }
        assert_eq!(Head::read(&[0; 13]), None);
    }

    #[test]
    fn never_says_none_by_accident() {
        let h = Head {
            time: Some(65_535),
            reply: Some(65_535),
            id: 0,
            piece: 0,
            last: true,
        };
        assert_eq!(h.write()[..4], [0xff, 0xfe, 0xff, 0xfe]);
    }
}
