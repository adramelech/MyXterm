//! What we typed. The server gets states of our *input* (keys and sizes, in order); a diff is what came between two of
//! them (W 4, W 5). We keep only what isn't confirmed.
//!
//! A state that was sent never changes: new keys make a new number. So nothing is lost and nothing typed twice,
//! whichever packets arrive.

use crate::limits::{MAX_INPUT_STATES, MAX_UNCONFIRMED};
use crate::wire;
use std::collections::VecDeque;
use zeroize::Zeroize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    /// So many bytes of `keys`.
    Keys(usize),
    Size(u16, u16),
}

impl What {
    /// Its share of a datagram.
    fn cost(self) -> usize {
        match self {
            What::Keys(n) => n,
            What::Size(..) => 16,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Item {
    /// The state it came with; `None` until it is sent.
    state: Option<u64>,
    what: What,
}

/// Keys in one state, and in one diff unless a single state is larger.
pub(crate) const STATE_KEYS: usize = 1024;

/// One sent state the server hasn't confirmed.
#[derive(Debug, Clone, Copy)]
struct Sent {
    number: u64,
    first: u64,
}

/// Input that was confirmed only after a long time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Confirmed {
    /// Bytes of keys, and how long ago the oldest was sent.
    pub bytes: usize,
    pub age: u64,
}

#[derive(Default)]
pub(crate) struct Input {
    /// The last size that was asked for.
    asked: Option<(u16, u16)>,
    keys: VecDeque<u8>,
    items: VecDeque<Item>,
    sent: VecDeque<Sent>,
    newest: u64,
    confirmed: u64,
}

impl Input {
    /// Takes keys, all or none: `false` when too much is unconfirmed already.
    pub(crate) fn keys(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > self.room() {
            return false;
        }
        if bytes.is_empty() {
            return true;
        }
        if self.keys.capacity() < MAX_UNCONFIRMED
            && self.keys.len() + bytes.len() > self.keys.capacity()
        {
            // Growing would leave a copy of typed text behind.
            let mut larger = VecDeque::with_capacity(
                (self.keys.len() + bytes.len())
                    .next_power_of_two()
                    .max(1024),
            );
            larger.extend(self.keys.iter());
            wipe(&mut self.keys);
            self.keys = larger;
        }
        self.keys.extend(bytes);
        match self.items.back_mut() {
            Some(Item {
                state: None,
                what: What::Keys(n),
            }) => *n += bytes.len(),
            _ => self.items.push_back(Item {
                state: None,
                what: What::Keys(bytes.len()),
            }),
        }
        true
    }

    pub(crate) fn room(&self) -> usize {
        MAX_UNCONFIRMED - self.keys.len()
    }

    /// A new window size. Of several in a row only the last is sent, and none that the server has been told already: it
    /// starts from a blank screen for each.
    pub(crate) fn size(&mut self, cols: u16, rows: u16) {
        if self.asked.replace((cols, rows)) == Some((cols, rows)) {
            return;
        }
        let what = What::Size(cols, rows);
        match self.items.back_mut() {
            Some(Item {
                state: None,
                what: w @ What::Size(..),
            }) => *w = what,
            _ => self.items.push_back(Item { state: None, what }),
        }
    }

    /// Something was typed that no packet has yet.
    pub(crate) fn unsent(&self) -> bool {
        self.items.back().is_some_and(|i| i.state.is_none()) && self.sent.len() < MAX_INPUT_STATES
    }

    /// Makes unsent input the newest state: at most [`STATE_KEYS`] of it, so that a state fits into one datagram and a
    /// lost packet of a long paste costs only itself.
    pub(crate) fn make_state(&mut self, now: u64) {
        if !self.unsent() {
            return;
        }
        self.newest += 1;
        let mut left = STATE_KEYS;
        let mut at = self.items.partition_point(|i| i.state.is_some());
        while let Some(i) = self.items.get_mut(at) {
            let size = i.what.cost();
            if size > left {
                let What::Keys(n) = &mut i.what else {
                    break;
                };
                let later = *n - left;
                *n = left;
                self.items.insert(
                    at + 1,
                    Item {
                        state: None,
                        what: What::Keys(later),
                    },
                );
                self.items[at].state = Some(self.newest);
                break;
            }
            i.state = Some(self.newest);
            left -= size;
            at += 1;
            if left == 0 {
                break;
            }
        }
        self.sent.push_back(Sent {
            number: self.newest,
            first: now,
        });
    }

    pub(crate) fn newest(&self) -> u64 {
        self.newest
    }

    pub(crate) fn confirmed(&self) -> u64 {
        self.confirmed
    }

    /// When the oldest unconfirmed state was sent first.
    pub(crate) fn waiting_since(&self) -> Option<u64> {
        self.sent.front().map(|s| s.first)
    }

    /// The server has everything up to `number`. `None`: it never got such a state from us.
    pub(crate) fn confirm(&mut self, number: u64, now: u64) -> Option<Confirmed> {
        if number > self.newest {
            return None;
        }
        let mut done = Confirmed { bytes: 0, age: 0 };
        if number <= self.confirmed {
            return Some(done);
        }
        self.confirmed = number;
        while let Some(s) = self.sent.front().filter(|s| s.number <= number) {
            done.age = done.age.max(now.saturating_sub(s.first));
            self.sent.pop_front();
        }
        while let Some(i) = self
            .items
            .front()
            .filter(|i| i.state.is_some_and(|s| s <= number))
        {
            if let What::Keys(n) = i.what {
                done.bytes += n;
            }
            self.items.pop_front();
        }
        self.drop_keys(done.bytes);
        Some(done)
    }

    /// The newest state a diff from `from` can lead to without getting too large; `from` itself if there is none.
    pub(crate) fn reach(&self, from: u64) -> u64 {
        let mut total = 0;
        let mut reached = from;
        for i in &self.items {
            let Some(state) = i.state else {
                break;
            };
            if state <= from {
                continue;
            }
            total += i.what.cost();
            if total > STATE_KEYS {
                return (state - 1).max(from + 1);
            }
            reached = state;
        }
        reached
    }

    /// Writes what came after state `from`, up to state `to`.
    pub(crate) fn diff(&self, from: u64, to: u64, out: &mut Vec<u8>) {
        let mut at = 0;
        for i in &self.items {
            let wanted = i.state.is_some_and(|s| s > from && s <= to);
            match i.what {
                What::Keys(n) => {
                    if wanted {
                        let (a, b) = self.keys.as_slices();
                        let end = at + n;
                        let first = &a[at.min(a.len())..end.min(a.len())];
                        let second = &b[at.saturating_sub(a.len())..end.saturating_sub(a.len())];
                        wire::put_keys(out, first, second);
                    }
                    at += n;
                }
                What::Size(c, r) if wanted => wire::put_size(out, c, r),
                What::Size(..) => {}
            }
        }
    }

    /// Typed text may be a password: what is confirmed is overwritten.
    fn drop_keys(&mut self, n: usize) {
        for b in self.keys.iter_mut().take(n) {
            *b = 0;
        }
        self.keys.drain(..n.min(self.keys.len()));
    }
}

fn wipe(keys: &mut VecDeque<u8>) {
    let (a, b) = keys.as_mut_slices();
    a.zeroize();
    b.zeroize();
}

impl Drop for Input {
    fn drop(&mut self) {
        wipe(&mut self.keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Part, server};

    fn diff(i: &Input, from: u64) -> String {
        let mut b = Vec::new();
        i.diff(from, i.newest(), &mut b);
        let parts = server::input(&b).unwrap();
        let text = |p: &Part<'_>| match p {
            Part::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            Part::Size(c, r) => format!("[{c}x{r}]"),
            Part::EchoAck(_) => "?".into(),
        };
        parts.iter().map(text).collect()
    }

    #[test]
    fn states_never_change() {
        let mut i = Input::default();
        i.size(80, 24);
        i.size(81, 24);
        i.make_state(0);
        assert!(i.keys(b"a") && i.keys(b"b"));
        i.make_state(1);
        i.keys(b"c");
        assert_eq!((i.newest(), i.unsent()), (2, true));
        assert_eq!(diff(&i, 0), "[81x24]ab", "what isn't in a state isn't sent");
        i.make_state(2);
        i.size(90, 30);
        i.keys(b"d");
        i.make_state(3);
        assert_eq!(diff(&i, 0), "[81x24]abc[90x30]d");
        assert_eq!(diff(&i, 2), "c[90x30]d");
        assert_eq!(diff(&i, 4), "");
        assert_eq!(i.confirm(2, 50), Some(Confirmed { bytes: 2, age: 50 }));
        assert_eq!(diff(&i, 2), "c[90x30]d");
        assert_eq!(i.waiting_since(), Some(2));
        assert_eq!(i.confirm(1, 60), Some(Confirmed { bytes: 0, age: 0 }));
        assert_eq!((i.confirmed(), i.confirm(5, 60)), (2, None));
        assert_eq!(i.confirm(4, 60), Some(Confirmed { bytes: 2, age: 58 }));
        assert_eq!(
            (diff(&i, 0), i.keys.len(), i.items.len()),
            (String::new(), 0, 0)
        );
        i.make_state(9);
        assert_eq!(i.newest(), 4, "nothing new, no new state");
    }

    /// Packs what is unsent into states, and returns how many keys each has.
    fn make_all(i: &mut Input) -> Vec<usize> {
        let mut sizes = Vec::new();
        while i.unsent() {
            let before = i.newest();
            i.make_state(0);
            sizes.push(diff(i, before).len());
        }
        sizes
    }

    #[test]
    fn bounds() {
        let mut i = Input::default();
        for n in 0..100 {
            assert!(i.keys(b"xxxxxxxxxx"));
            i.make_state(n);
        }
        assert_eq!((i.newest(), i.unsent()), (MAX_INPUT_STATES as u64, false));
        assert_eq!(i.room(), MAX_UNCONFIRMED - 1000);
        assert!(!i.keys(&vec![0; MAX_UNCONFIRMED - 999]));
        assert!(i.keys(&vec![b'y'; MAX_UNCONFIRMED - 1000]) && !i.keys(b"z") && i.keys(b""));
        assert_eq!(i.confirm(1, 0).map(|c| c.bytes), Some(10));
        assert!(i.unsent());
    }

    #[test]
    fn a_long_paste_is_many_states() {
        let mut i = Input::default();
        i.size(80, 24);
        i.keys(&[b'p'; 2500]);
        i.size(90, 24);
        i.keys(&[b'q'; 10]);
        assert_eq!(make_all(&mut i), [1008 + 7, 1024, 468 + 7 + 10]);
        assert_eq!(
            (i.reach(0), i.reach(1), i.reach(2), i.reach(3)),
            (1, 2, 3, 3)
        );
        i.keys(b"r");
        i.make_state(0);
        assert_eq!((i.reach(2), i.reach(3), i.reach(4)), (4, 4, 4));
        let mut b = Vec::new();
        i.diff(0, 1, &mut b);
        assert_eq!(
            server::input(&b).unwrap().len(),
            2,
            "only up to the state asked for"
        );

        // Across the ring's seam.
        i.confirm(4, 0);
        for n in b'a'..=b'z' {
            assert!(i.keys(&[n; 999]) && i.keys(&[n; 500]));
            let from = i.newest();
            assert_eq!(make_all(&mut i), [1024, 475]);
            assert_eq!(diff(&i, from), String::from_utf8_lossy(&[n; 1499]));
            i.confirm(i.newest(), 0);
        }
    }
}
