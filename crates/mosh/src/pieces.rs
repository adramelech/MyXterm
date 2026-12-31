//! Joins the pieces of one instruction. One at a time: as soon as a newer one begins, an unfinished older one is worth
//! nothing (W 3), and a second buffer would be a gift to an attacker.

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::datagram::Head;
use crate::limits::{KEEP_BUFFER, MAX_JOINED, MAX_PIECES};

#[derive(Default)]
pub(crate) struct Pieces {
    id: u64,
    /// The one with `id` is finished or given up.
    done: bool,
    begun: bool,
    /// The pieces' bytes, in the order they came.
    bytes: Vec<u8>,
    /// Where piece n lies in `bytes`: start and length.
    at: Vec<Option<(u32, u32)>>,
    have: usize,
    /// How many there are, once the last one is here.
    count: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Added {
    /// All pieces are here: read them with [`Pieces::whole`].
    Complete,
    /// More are missing, or this one isn't needed.
    Not,
    /// They don't fit together or are too many. The instruction is given up.
    Broken,
}

impl Pieces {
    pub(crate) fn add(&mut self, head: &Head, body: &[u8]) -> Added {
        if self.begun && (head.id < self.id || head.id == self.id && self.done) {
            return Added::Not;
        }
        if !self.begun || head.id > self.id {
            self.clear();
            self.begun = true;
            self.id = head.id;
        }
        let n = usize::from(head.piece);
        if self.at.get(n).is_some_and(Option::is_some) {
            // A piece that is here already is never replaced.
            return Added::Not;
        }
        let end = n.saturating_add(1);
        let count = self.count.or(head.last.then_some(end));
        let fits = end <= MAX_PIECES
            && self.bytes.len().saturating_add(body.len()) <= MAX_JOINED
            && count.is_none_or(|c| end <= c && self.at.len() <= c && head.last == (end == c));
        if !fits {
            self.clear();
            self.done = true;
            return Added::Broken;
        }
        self.count = count;
        if self.at.len() < end {
            self.at.resize(end, None);
        }
        // Both fit 32 bits: MAX_JOINED.
        if let Some(slot) = self.at.get_mut(n) {
            *slot = Some((self.bytes.len() as u32, body.len() as u32));
        }
        self.bytes.extend_from_slice(body);
        self.have = self.have.saturating_add(1);
        if self.count != Some(self.have) {
            return Added::Not;
        }
        self.done = true;
        Added::Complete
    }

    /// The pieces in their order, after [`Added::Complete`].
    pub(crate) fn whole(&self) -> impl Iterator<Item = &[u8]> {
        self.at.iter().flatten().filter_map(|(start, len)| {
            let start = *start as usize;
            self.bytes.get(start..start.saturating_add(*len as usize))
        })
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.bytes.shrink_to(KEEP_BUFFER);
        self.at.clear();
        self.have = 0;
        self.count = None;
        self.done = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(id: u64, piece: u16, last: bool) -> Head {
        Head {
            time: None,
            reply: None,
            id,
            piece,
            last,
        }
    }

    fn whole(p: &Pieces) -> Vec<u8> {
        p.whole().flatten().copied().collect()
    }

    #[test]
    fn any_order_and_repeats() {
        let mut p = Pieces::default();
        assert_eq!(p.add(&head(0, 2, true), b"cc"), Added::Not);
        assert_eq!(p.add(&head(0, 0, false), b"a"), Added::Not);
        assert_eq!(p.add(&head(0, 0, false), b"changed"), Added::Not);
        assert_eq!(p.add(&head(0, 1, false), b"bbb"), Added::Complete);
        assert_eq!(whole(&p), b"abbbcc");
        assert_eq!(
            p.add(&head(0, 1, false), b"bbb"),
            Added::Not,
            "finished once"
        );
        assert_eq!(p.add(&head(1, 0, true), b"next"), Added::Complete);
        assert_eq!(whole(&p), b"next");
    }

    #[test]
    fn a_newer_one_ends_the_older() {
        let mut p = Pieces::default();
        assert_eq!(p.add(&head(7, 0, false), b"a"), Added::Not);
        assert_eq!(p.add(&head(9, 1, true), b"y"), Added::Not);
        assert_eq!(p.add(&head(7, 1, true), b"b"), Added::Not);
        assert_eq!(p.add(&head(9, 0, false), b"x"), Added::Complete);
        assert_eq!(whole(&p), b"xy");
    }

    #[test]
    fn bounds() {
        // A piece after the last one, a second last one, a last one before pieces that are here.
        for (first, second) in [
            ((1, true), (2, false)),
            ((1, true), (0, true)),
            ((3, false), (1, true)),
        ] {
            let mut p = Pieces::default();
            assert_eq!(p.add(&head(1, first.0, first.1), b"a"), Added::Not);
            assert_eq!(p.add(&head(1, second.0, second.1), b"b"), Added::Broken);
            assert_eq!(
                p.add(&head(1, 0, true), b"b"),
                Added::Not,
                "given up for good"
            );
            assert_eq!(p.add(&head(2, 0, true), b"b"), Added::Complete);
        }
        let mut p = Pieces::default();
        assert_eq!(
            p.add(&head(1, MAX_PIECES as u16, false), b""),
            Added::Broken
        );
        let piece = vec![0; 2000];
        let mut p = Pieces::default();
        let n = (0..).find(|n| p.add(&head(1, *n, false), &piece) == Added::Broken);
        assert_eq!(n, Some((MAX_JOINED / 2000) as u16));
        assert!(p.bytes.capacity() <= KEEP_BUFFER && p.bytes.is_empty());
    }
}
