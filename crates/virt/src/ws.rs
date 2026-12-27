//! WebSocket frames (RFC 6455), a client's side and only what a console needs: binary data both ways, ping, pong and
//! close. The server's frames are untrusted: anything outside the rules ends the connection, and nothing is kept but
//! the few bytes of a frame's head or of a ping.

pub(crate) const BINARY: u8 = 2;
pub(crate) const CLOSE: u8 = 8;
pub(crate) const PING: u8 = 9;
pub(crate) const PONG: u8 = 10;

/// The server broke the rules.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Broken;

#[derive(Default)]
pub(crate) struct Frames {
    /// The head of the next frame, as far as it came.
    head: Vec<u8>,
    /// What is still to come of the frame `op`.
    left: u64,
    op: u8,
    /// The payload of a ping, pong or close.
    small: Vec<u8>,
    /// A message goes on in the next data frame.
    open: bool,
    closed: bool,
}

impl Frames {
    /// Takes what came. The console's bytes go to `data`, the payloads of pings to `pings`. `true`: the server closed.
    pub fn feed(
        &mut self,
        mut bytes: &[u8],
        data: &mut Vec<u8>,
        pings: &mut Vec<Vec<u8>>,
    ) -> Result<bool, Broken> {
        while !bytes.is_empty() && !self.closed {
            if self.left == 0 {
                self.head.push(bytes[0]);
                bytes = &bytes[1..];
                if self.head()? && self.left == 0 {
                    self.ended(pings);
                }
                continue;
            }
            let n = usize::try_from(self.left).map_or(bytes.len(), |l| l.min(bytes.len()));
            let (now, rest) = bytes.split_at(n);
            match self.op >= CLOSE {
                true => self.small.extend_from_slice(now),
                false => data.extend_from_slice(now),
            }
            self.left -= n as u64;
            bytes = rest;
            if self.left == 0 {
                self.ended(pings);
            }
        }
        Ok(self.closed)
    }

    /// Whether the head is complete; then `op` and `left` are the frame's.
    fn head(&mut self) -> Result<bool, Broken> {
        let h = &self.head;
        let [first, second, more @ ..] = h.as_slice() else {
            return Ok(false);
        };
        let (last, op, short) = (first & 0x80 != 0, first & 0x0F, second & 0x7F);
        // Reserved bits belong to extensions, and none was asked for. A server's frame is never masked.
        if first & 0x70 != 0 || second & 0x80 != 0 {
            return Err(Broken);
        }
        match op {
            0 if self.open => {}
            BINARY if !self.open => {}
            CLOSE | PING | PONG if last && short <= 125 => {}
            _ => return Err(Broken),
        }
        let need = match short {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        if more.len() < need {
            return Ok(false);
        }
        self.left = match need {
            0 => short.into(),
            _ => more.iter().fold(0, |n, b| n << 8 | u64::from(*b)),
        };
        if self.left >> 63 != 0 {
            return Err(Broken);
        }
        if op < CLOSE {
            self.open = !last;
        }
        self.op = op;
        self.head.clear();
        Ok(true)
    }

    fn ended(&mut self, pings: &mut Vec<Vec<u8>>) {
        let small = std::mem::take(&mut self.small);
        match self.op {
            PING => pings.push(small),
            CLOSE => self.closed = true,
            _ => {}
        }
    }
}

/// One whole frame of a client, masked with `mask` (new and random for every frame).
pub(crate) fn frame(op: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 14);
    f.push(0x80 | op);
    match payload.len() {
        n @ 0..=125 => f.push(0x80 | n as u8),
        n => match u16::try_from(n) {
            Ok(n) => {
                f.push(0x80 | 126);
                f.extend_from_slice(&n.to_be_bytes());
            }
            Err(_) => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        },
    }
    f.extend_from_slice(&mask);
    f.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    type Said = (Vec<u8>, Vec<Vec<u8>>, Result<bool, Broken>);

    fn all(bytes: &[u8], step: usize) -> Said {
        let (mut f, mut data, mut pings) = (Frames::default(), Vec::new(), Vec::new());
        let mut last = Ok(false);
        for part in bytes.chunks(step) {
            last = f.feed(part, &mut data, &mut pings);
            if last.is_err() {
                break;
            }
        }
        (data, pings, last)
    }

    #[test]
    fn frames_are_read_however_they_are_cut() {
        let long = vec![7u8; 300];
        let mut b = vec![0x82, 3, 1, 2, 3, 0x89, 2, 9, 9];
        // A message in two frames with a ping between them, an empty frame, a long one, a pong nobody asked for.
        b.extend([0x02, 1, 4, 0x89, 0, 0x80, 1, 5, 0x82, 0, 0x8A, 1, 1]);
        b.extend([0x82, 126, 1, 44]);
        b.extend(&long);
        b.extend([0x82, 127, 0, 0, 0, 0, 0, 0, 0, 1, 6]);
        b.extend([0x88, 2, 3, 0xE8, 0x82, 1, 99]);
        let mut want = vec![1, 2, 3, 4, 5];
        want.extend(&long);
        want.push(6);
        for step in [1, 2, 3, 7, 1000] {
            // What comes after the close isn't read.
            assert_eq!(
                all(&b, step),
                (want.clone(), vec![vec![9, 9], vec![]], Ok(true)),
                "{step}"
            );
        }
    }

    #[test]
    fn a_server_that_breaks_the_rules_ends_the_connection() {
        for bad in [
            &[0xC2, 1, 0][..],                       // a reserved bit
            &[0x82, 0x81, 0, 0, 0, 0, 0],            // masked
            &[0x81, 1, b'a'],                        // text
            &[0x80, 1, 0],                           // goes on with nothing
            &[0x02, 1, 0, 0x82, 1, 0],               // a new message inside another
            &[0x09, 0],                              // a ping in parts
            &[0x89, 126, 0, 126],                    // a long ping
            &[0x83, 0],                              // an unknown kind
            &[0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0], // longer than there is
        ] {
            assert_eq!(all(bad, 1).2, Err(Broken), "{bad:?}");
        }
    }

    #[test]
    fn a_clients_frame_is_masked_and_whole() {
        // RFC 6455, 5.7.
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let hello = [
            0x82, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
        ];
        assert_eq!(frame(BINARY, b"Hello", mask), hello);
        assert_eq!(frame(CLOSE, b"", mask)[..2], [0x88, 0x80]);
        assert_eq!(frame(BINARY, &[0; 126], mask)[..4], [0x82, 0xFE, 0, 126]);
        let long = frame(BINARY, &[0; 70_000], mask);
        assert_eq!(long[..10], [0x82, 0xFF, 0, 0, 0, 0, 0, 1, 0x11, 0x70]);
        assert_eq!(long.len(), 70_014);
    }
}
