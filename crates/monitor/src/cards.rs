//! NVIDIA graphics cards (MON-004): the lines of `nvidia-smi --query-gpu=… --format=csv,noheader,nounits`.

use crate::proc::clean;

pub const MAX_CARDS: usize = 32;

/// One card. A figure that this card or its driver doesn't tell ("[N/A]") is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub index: u32,
    pub name: String,
    /// 0 to 1.
    pub busy: Option<f32>,
    /// Bytes.
    pub used: Option<u64>,
    pub total: Option<u64>,
    pub celsius: Option<u16>,
}

impl Card {
    /// The share of its memory in use.
    pub fn memory(&self) -> Option<f32> {
        let total = self.total.filter(|t| *t > 0)?;
        Some((self.used? as f64 / total as f64).min(1.0) as f32)
    }
}

/// What isn't a line of the table is left out: a driver that fails says so in words.
pub fn cards(text: &str) -> Vec<Card> {
    text.lines()
        .filter_map(|l| {
            // The name is the host's own words, a comma among them too: the figures are taken from the end.
            let mut end = l.rsplitn(5, ',').map(str::trim);
            let (celsius, total, used, busy) = (end.next()?, end.next()?, end.next()?, end.next()?);
            let (index, name) = end.next()?.split_once(',')?;
            let mib = |s: &str| s.parse::<u64>().ok()?.checked_mul(1 << 20);
            Some(Card {
                index: index.trim().parse().ok()?,
                name: clean(name.trim()),
                busy: (busy.parse::<u8>().ok())
                    .filter(|b| *b <= 100)
                    .map(|b| f32::from(b) / 100.0),
                used: mib(used),
                total: mib(total),
                celsius: celsius.parse().ok().filter(|c| *c < 1000),
            })
        })
        .take(MAX_CARDS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_and_what_they_dont_tell() {
        let all = cards(
            "0, NVIDIA GeForce RTX 3090, 97, 10240, 24576, 71\n\
             1, Tesla K80, [N/A], [Not Supported], 11441, 45\n\
             2, a, b, 5, 1, 0, 30\n",
        );
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[0],
            Card {
                index: 0,
                name: "NVIDIA GeForce RTX 3090".into(),
                busy: Some(0.97),
                used: Some(10 << 30),
                total: Some(24 << 30),
                celsius: Some(71),
            }
        );
        assert!(all[0].memory().is_some_and(|m| (0.41..0.42).contains(&m)));
        assert_eq!(
            (all[1].busy, all[1].used, all[1].memory()),
            (None, None, None)
        );
        assert_eq!((all[2].name.as_str(), all[2].memory()), ("a, b", None));
    }

    #[test]
    fn words_are_no_cards() {
        for t in [
            "",
            "NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver. Make sure, that, it, runs\n",
            "No devices were found\n",
            "x, y, 1, 1, 1, 1\n",
        ] {
            assert_eq!(cards(t), [], "{t}");
        }
        let many =
            "0, a\u{1b}[2J, 101, 99999999999999999999, 18446744073709551615, -4\n".repeat(99);
        let all = cards(&many);
        assert_eq!(all.len(), MAX_CARDS);
        assert_eq!(all[0].name, "a\u{FFFD}[2J");
        assert_eq!(
            (all[0].busy, all[0].used, all[0].total, all[0].celsius),
            (None, None, None, None)
        );
    }
}
