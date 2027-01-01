//! Where one message ends and the next begins on a TCP connection (RFC 6587): a length in front, or a line feed behind.
//! Senders mix the two, so each message is looked at for itself.

use super::parse::MAX_MESSAGE;

/// The digits of the biggest length somebody may announce.
const DIGITS: usize = 7;

/// One UDP packet is one message, but some senders put the length in front there as well (`logger --octet-count`).
pub fn packet(all: &[u8]) -> &[u8] {
    let end = all.iter().take(DIGITS + 1).position(|b| *b == b' ');
    let rest = end.map_or(all, |e| &all[e + 1..]);
    let digits = &all[..end.unwrap_or(0)];
    let same = std::str::from_utf8(digits).is_ok_and(|d| d == rest.len().to_string());
    match same && rest.starts_with(b"<") {
        true => rest,
        false => all,
    }
}

#[derive(Default)]
pub struct Frames {
    /// What came of a message that isn't complete.
    have: Vec<u8>,
    /// Bytes of an announced message that are still to come: `have` is it so far.
    counted: Option<usize>,
    /// More came than is kept; the rest is thrown away up to its end.
    cut: bool,
}

impl Frames {
    fn keep(&mut self, b: &[u8]) {
        let room = MAX_MESSAGE.saturating_sub(self.have.len());
        self.cut |= b.len() > room;
        self.have.extend_from_slice(&b[..b.len().min(room)]);
    }

    fn give(&mut self, to: &mut impl FnMut(&[u8], bool)) {
        // An empty line is no message.
        if self.have.iter().any(|b| !matches!(b, b'\r' | b'\0' | b' ')) {
            to(&self.have, self.cut);
        }
        self.have.clear();
        (self.counted, self.cut) = (None, false);
    }

    /// Takes what came and gives every message that is complete, with whether it was cut.
    pub fn push(&mut self, mut data: &[u8], mut to: impl FnMut(&[u8], bool)) {
        while let Some(first) = data.first() {
            if let Some(left) = self.counted {
                let n = left.min(data.len());
                self.keep(&data[..n]);
                data = &data[n..];
                self.counted = Some(left - n);
                if left == n {
                    self.give(&mut to);
                }
                continue;
            }
            // "123 " in front of a message.
            let number = !self.cut
                && self.have.len() <= DIGITS
                && self.have.iter().all(u8::is_ascii_digit)
                && (first.is_ascii_digit() || (*first == b' ' && !self.have.is_empty()));
            if number {
                data = &data[1..];
                if *first != b' ' {
                    self.have.push(*first);
                    continue;
                }
                let n = (std::str::from_utf8(&self.have).ok()).and_then(|t| t.parse().ok());
                match n
                    .filter(|n: &usize| *n > 0 && self.have.len() <= DIGITS && self.have[0] != b'0')
                {
                    Some(n) => {
                        self.have.clear();
                        self.counted = Some(n);
                    }
                    None => self.keep(b" "),
                }
                continue;
            }
            let end = data.iter().position(|b| matches!(b, b'\n' | b'\0'));
            let n = end.unwrap_or(data.len());
            self.keep(&data[..n]);
            data = &data[(n + usize::from(end.is_some()))..];
            if end.is_some() {
                self.give(&mut to);
            }
        }
    }

    /// The connection is over: what is left counts as a message.
    pub fn end(&mut self, mut to: impl FnMut(&[u8], bool)) {
        self.cut |= self.counted.is_some();
        self.give(&mut to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_with_its_length_in_front() {
        assert_eq!(packet(b"5 <1>ab"), b"<1>ab");
        for as_it_is in [
            &b"6 <1>ab"[..],
            b"5 12345",
            b"<1>5 <1>ab",
            b" ",
            b"",
            b"05 <1>ab",
        ] {
            assert_eq!(packet(as_it_is), as_it_is);
        }
    }

    fn all(pieces: &[&[u8]]) -> Vec<(String, bool)> {
        let (mut f, mut out) = (Frames::default(), Vec::new());
        let mut to = |b: &[u8], cut| out.push((String::from_utf8_lossy(b).into_owned(), cut));
        for p in pieces {
            f.push(p, &mut to);
        }
        f.end(&mut to);
        out
    }

    #[test]
    fn both_ways_and_mixed_however_they_are_cut() {
        let data = b"5 <1>ab<2>line one\n\n7 <3>x\ny\n<4>two\r\n0 zero\n12345678 no\n3 <5>";
        let want = [
            ("<1>ab", false),
            ("<2>line one", false),
            ("<3>x\ny\n", false),
            ("<4>two\r", false),
            ("0 zero", false),
            ("12345678 no", false),
            ("<5>", false),
        ]
        .map(|(t, c)| (t.to_string(), c));
        assert_eq!(all(&[data]), want);
        for n in 1..data.len() {
            assert_eq!(all(&data.chunks(n).collect::<Vec<_>>()), want, "{n}");
        }
    }

    /// Whatever length is announced, no more than one message's room is taken.
    #[test]
    fn a_giant_is_cut_and_the_next_one_is_whole() {
        let long = vec![b'x'; 100_000];
        let got = all(&[b"100000 ", &long, b"<1>next\n", &long, b"\n<2>last\n"]);
        assert_eq!(got.len(), 4);
        assert_eq!((got[0].0.len(), got[0].1), (MAX_MESSAGE, true));
        assert_eq!(got[1], ("<1>next".into(), false));
        assert_eq!((got[2].0.len(), got[2].1), (MAX_MESSAGE, true));
        assert_eq!(got[3], ("<2>last".into(), false));
        let mut f = Frames::default();
        for _ in 0..100 {
            f.push(&long, |_, _| panic!("never complete"));
        }
        assert!(f.have.capacity() <= 2 * MAX_MESSAGE);
        assert_eq!(all(&[b"9999999 abc"]), [("abc".into(), true)]);
    }
}
