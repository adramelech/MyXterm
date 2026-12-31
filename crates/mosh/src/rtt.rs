//! How long the way there and back takes. The server writes the times it is made of, so whatever it decides has a bound
//! of its own: how long a paste waits before its rest is dropped is at most `client::LONGEST_PATIENCE`.

/// Samples above this are nonsense: the clock's 16 bits wrap after 65 s, and a sleep makes anything possible.
const LONGEST: u64 = 10_000;

/// Smoothed round trip and its spread, by TCP's formula (RFC 6298, 2.2 and 2.3). Milliseconds.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Rtt {
    known: Option<(u64, u64)>,
}

impl Rtt {
    pub(crate) fn sample(&mut self, ms: u64) {
        if ms > LONGEST {
            return;
        }
        // In eighths, so that small values don't round away.
        let new = ms * 8;
        self.known = Some(match self.known {
            None => (new, new / 2),
            Some((mean, spread)) => {
                let off = mean.abs_diff(new);
                ((mean * 7 + new) / 8, (spread * 3 + off) / 4)
            }
        });
    }

    pub(crate) fn mean(&self) -> Option<u64> {
        self.known.map(|(m, _)| m / 8)
    }

    /// After this long an answer is late: mean and four spreads, and 1 s before anything is known (RFC 6298, 2.1 to 2.3).
    /// The 50 ms at least are in the authors' paper (Winstein and Balakrishnan, "Mosh: An Interactive Remote Shell for
    /// Mobile Clients", USENIX ATC 2012, 2.2). The 3 s at most are our choice.
    pub(crate) fn late(&self) -> u64 {
        self.known
            .map_or(1_000, |(m, s)| ((m + 4 * s) / 8).clamp(50, 3_000))
    }

    /// Between two packets with new input: half a round trip (the same paper, 2.3). The bounds are our choice: 20 ms joins
    /// fast typing into 50 packets a second, 250 ms keeps a paste going on a slow line.
    pub(crate) fn pace(&self) -> u64 {
        self.mean().map_or(20, |m| (m / 2).clamp(20, 250))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_samples() {
        let mut r = Rtt::default();
        assert_eq!((r.mean(), r.late(), r.pace()), (None, 1_000, 20));
        r.sample(200);
        assert_eq!((r.mean(), r.late(), r.pace()), (Some(200), 600, 100));
        for _ in 0..50 {
            r.sample(200);
        }
        assert_eq!((r.mean(), r.late()), (Some(200), 200));
        r.sample(60_000);
        assert_eq!(r.mean(), Some(200));
        for _ in 0..100 {
            r.sample(0);
        }
        assert_eq!((r.mean(), r.late(), r.pace()), (Some(0), 50, 20));
        for _ in 0..200 {
            r.sample(9_999);
        }
        assert_eq!((r.late(), r.pace()), (3_000, 250));
    }
}
