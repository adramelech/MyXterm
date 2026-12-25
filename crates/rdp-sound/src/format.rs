//! The formats MyXterm takes: 16-bit PCM only (decision of the owner's design: no decoder means the smallest attack
//! surface).

/// One 16-bit little-endian PCM format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Format {
    /// Frames per second.
    pub rate: u32,
    /// 1 or 2.
    pub channels: u8,
}

impl Format {
    const fn new(rate: u32, channels: u8) -> Self {
        Self { rate, channels }
    }

    /// Bytes of one frame.
    pub fn frame_bytes(self) -> usize {
        2 * usize::from(self.channels)
    }
}

/// What is asked for, best first.
const PREFERRED: [Format; 4] = [
    Format::new(48_000, 2),
    Format::new(44_100, 2),
    Format::new(48_000, 1),
    Format::new(44_100, 1),
];
/// Taken only from a server that has none of [`PREFERRED`].
const FALLBACK: [Format; 2] = [Format::new(22_050, 2), Format::new(22_050, 1)];

/// The formats to answer a server's list with, best first: at most four, whatever the server lists. Empty: this
/// server has no format MyXterm plays.
///
/// `offered` answers whether the server has this format as 16-bit PCM.
pub fn choose(offered: impl Fn(Format) -> bool) -> Vec<Format> {
    let pick =
        |list: &[Format]| -> Vec<Format> { list.iter().copied().filter(|f| offered(*f)).collect() };
    let best = pick(&PREFERRED);
    if best.is_empty() {
        pick(&FALLBACK)
    } else {
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_format_comes_first_and_22050_only_when_alone() {
        let all = choose(|_| true);
        assert_eq!(all, PREFERRED);
        assert_eq!(choose(|f| f.rate == 22_050), FALLBACK);
        assert_eq!(
            choose(|f| f == Format::new(44_100, 1) || f.rate == 22_050),
            [Format::new(44_100, 1)]
        );
        assert!(choose(|_| false).is_empty());
    }
}
