//! The messages of one run, in memory. It has an end in messages and in bytes, and one loud sender can't push the
//! others out: when it is full, the oldest of the one that holds most go.

use super::parse::Message;
use crate::hub::whom;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

pub const MAX_MESSAGES: usize = 50_000;
pub const MAX_BYTES: usize = 32 << 20;
/// More in one second are only counted.
pub const MAX_PER_SECOND: u32 = 5000;
/// Of one sender: a loud one must not take the second from the others.
pub const MAX_EACH_SECOND: u32 = 1000;
/// Senders counted one by one; more count together, under `0.0.0.0`.
pub const MAX_SENDERS: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Everything that came.
    pub came: u64,
    /// Kept once, and gone for newer ones.
    pub pushed_out: u64,
    /// Never kept: too many in one second.
    pub too_fast: u64,
}

/// What a page wants to see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Anywhere in the line, upper and lower case alike.
    pub text: String,
    /// This one and worse; messages that don't say theirs are always shown.
    pub severity: Option<u8>,
    pub from: Option<IpAddr>,
}

impl Filter {
    fn wants(&self, m: &Message, text: &str) -> bool {
        self.from.is_none_or(|f| f == m.from)
            && (self.severity).is_none_or(|s| m.severity.is_none_or(|own| own <= s))
            && (text.is_empty() || has(m.line(), text))
    }
}

/// `needle` is in lower case.
fn has(line: &str, needle: &str) -> bool {
    if needle.is_ascii() {
        let (l, n) = (line.as_bytes(), needle.as_bytes());
        return l.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    line.to_lowercase().contains(needle)
}

/// What a page has already, to be given back for the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    number: u64,
    pushed_out: u64,
}

pub struct News {
    /// All that fit the filter, not only the new ones: older messages have gone.
    pub all: bool,
    pub messages: Vec<Arc<Message>>,
    pub seen: Seen,
    pub counts: Counts,
}

/// What was kept since `began`.
struct Second {
    began: Instant,
    kept: u32,
    each: HashMap<IpAddr, u32>,
}

impl Second {
    /// Whether one more of `whom` may be kept in this second.
    fn takes(&mut self, whom: IpAddr) -> bool {
        if self.kept >= MAX_PER_SECOND {
            return false;
        }
        let n = self.each.entry(whom).or_default();
        if *n >= MAX_EACH_SECOND {
            return false;
        }
        (*n, self.kept) = (*n + 1, self.kept + 1);
        true
    }
}

#[derive(Default)]
struct Inside {
    list: VecDeque<Arc<Message>>,
    bytes: usize,
    counts: Counts,
    senders: HashMap<IpAddr, u64>,
    second: Option<Second>,
}

#[derive(Default)]
pub struct Store(Mutex<Inside>);

impl Store {
    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `None`: only counted.
    pub fn put(&self, from: IpAddr, raw: &[u8], cut: bool) -> Option<Arc<Message>> {
        let mut s = self.inside();
        s.counts.came += 1;
        let sender = match s.senders.contains_key(&from) || s.senders.len() < MAX_SENDERS {
            true => from,
            false => Ipv4Addr::UNSPECIFIED.into(),
        };
        *s.senders.entry(sender).or_default() += 1;
        let now = Instant::now();
        let over = |t: &Second| now.duration_since(t.began) >= Duration::from_secs(1);
        if s.second.as_ref().is_none_or(over) {
            s.second = Some(Second {
                began: now,
                kept: 0,
                each: HashMap::new(),
            });
        }
        if !s.second.as_mut().is_some_and(|t| t.takes(whom(from))) {
            s.counts.too_fast += 1;
            return None;
        }
        let m = Arc::new(Message::new(
            s.counts.came,
            SystemTime::now(),
            from,
            raw,
            cut,
        ));
        s.bytes += m.weight();
        s.list.push_back(Arc::clone(&m));
        if s.list.len() > MAX_MESSAGES || s.bytes > MAX_BYTES {
            s.make_room();
        }
        Some(m)
    }

    pub fn clear(&self) {
        let mut s = self.inside();
        s.counts.pushed_out += s.list.len() as u64;
        (s.list, s.bytes) = (VecDeque::new(), 0);
    }

    pub fn counts(&self) -> Counts {
        self.inside().counts
    }

    /// Who sent how many, the loudest first. `0.0.0.0`: all that came after the first [`MAX_SENDERS`].
    pub fn senders(&self) -> Vec<(IpAddr, u64)> {
        let mut all: Vec<_> = self
            .inside()
            .senders
            .iter()
            .map(|(a, n)| (*a, *n))
            .collect();
        all.sort_by_key(|(a, n)| (std::cmp::Reverse(*n), *a));
        all
    }

    /// What came since `seen` and fits. Looks at every message when there is much to look at: not on the UI's thread.
    pub fn news(&self, seen: Option<Seen>, filter: &Filter) -> News {
        let (list, counts, all) = {
            let s = self.inside();
            // A page that keeps what this store let go would hold more than its bounds.
            let all = seen.is_none_or(|p| p.pushed_out != s.counts.pushed_out);
            let from = match seen.filter(|_| !all) {
                Some(p) => s.list.partition_point(|m| m.number <= p.number),
                None => 0,
            };
            // Only pointers are copied while the servers wait.
            let list: Vec<_> = s.list.iter().skip(from).cloned().collect();
            (list, s.counts, all)
        };
        let text = filter.text.trim().to_lowercase();
        let messages = list.into_iter().filter(|m| filter.wants(m, &text));
        News {
            all,
            messages: messages.collect(),
            seen: Seen {
                number: counts.came,
                pushed_out: counts.pushed_out,
            },
            counts,
        }
    }
}

impl Inside {
    /// Room for a while, so that a full store doesn't look for room with every message.
    fn make_room(&mut self) {
        let mut each: HashMap<IpAddr, (usize, VecDeque<usize>)> = HashMap::new();
        for m in &self.list {
            let of = each.entry(whom(m.from)).or_default();
            of.0 += m.weight();
            of.1.push_back(m.weight());
        }
        let mut loud: BinaryHeap<(usize, IpAddr)> = each.iter().map(|(a, of)| (of.0, *a)).collect();
        let mut go: HashMap<IpAddr, usize> = HashMap::new();
        let (mut count, mut bytes) = (self.list.len(), self.bytes);
        while count > MAX_MESSAGES / 16 * 15 || bytes > MAX_BYTES / 16 * 15 {
            let Some((_, a)) = loud.pop() else { break };
            let Some(of) = each.get_mut(&a) else { break };
            if let Some(w) = of.1.pop_front() {
                (count, bytes) = (count - 1, bytes - w);
                of.0 -= w;
                *go.entry(a).or_default() += 1;
                loud.push((of.0, a));
            }
        }
        self.counts.pushed_out += (self.list.len() - count) as u64;
        self.bytes = bytes;
        self.list.retain(|m| match go.get_mut(&whom(m.from)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4((0x0A00_0000 + n).into())
    }

    /// Past the limit for one second.
    fn put(s: &Store, from: IpAddr, text: &str) {
        s.inside().second = None;
        assert!(s.put(from, text.as_bytes(), false).is_some());
    }

    #[test]
    fn a_loud_sender_pushes_only_itself_out() {
        let s = Store::default();
        for i in 0..100 {
            put(&s, ip(1), &format!("<11>quiet {i}"));
        }
        for i in 0..120_000 {
            put(&s, ip(2), &format!("<14>loud {i}"));
        }
        let of = |a: u32| {
            let from = Some(ip(a));
            let f = Filter {
                from,
                ..Filter::default()
            };
            s.news(None, &f).messages
        };
        assert_eq!(of(1).len(), 100, "all of the quiet one are there");
        let loud = of(2);
        assert_eq!(
            loud.last().expect("some").text(),
            "loud 119999",
            "the newest stay"
        );
        assert!(loud.windows(2).all(|w| w[0].number < w[1].number));
        let c = s.counts();
        assert_eq!(c.came, 120_100);
        assert_eq!(c.pushed_out as usize, 120_100 - 100 - loud.len());
        assert!(s.inside().list.len() <= MAX_MESSAGES);
        assert_eq!(s.senders(), [(ip(2), 120_000), (ip(1), 100)]);
    }

    #[test]
    fn it_has_an_end_in_bytes_and_senders() {
        let s = Store::default();
        let long = "x".repeat(8000);
        for i in 0..20_000 {
            put(&s, ip(i % 3000), &long);
        }
        let n = s.inside();
        assert!(n.bytes <= MAX_BYTES);
        assert_eq!(n.bytes, n.list.iter().map(|m| m.weight()).sum::<usize>());
        assert_eq!(n.senders.len(), MAX_SENDERS + 1);
        assert_eq!(n.senders.values().sum::<u64>(), 20_000);
    }

    #[test]
    fn a_flood_is_counted_and_not_kept() {
        let s = Store::default();
        let began = Instant::now();
        for _ in 0..200_000 {
            s.put(ip(1), b"<14>x", false);
        }
        let seconds = began.elapsed().as_secs() as usize + 1;
        let c = s.counts();
        assert_eq!(c.came, 200_000);
        let kept = c.came - c.too_fast;
        assert!(
            kept as usize <= (seconds + 1) * MAX_EACH_SECOND as usize,
            "{kept}"
        );
    }

    /// Code review R1, C-S7: a flood of one sender, and what a real device says in the same second.
    #[test]
    fn a_loud_sender_leaves_the_second_to_the_others() {
        let mut second = Second {
            began: Instant::now(),
            kept: 0,
            each: HashMap::new(),
        };
        let of = |s: &mut Second, a: u32, n: u32| (0..n).filter(|_| s.takes(ip(a))).count();
        assert_eq!(of(&mut second, 1, 9000), 1000);
        assert_eq!(of(&mut second, 2, 7), 7);
        // Many made-up ones still have one end together.
        let rest: usize = (3..100).map(|a| of(&mut second, a, 500)).sum();
        assert_eq!(rest, 5000 - 1007);
        assert_eq!(of(&mut second, 2, 1), 0);
        assert!(second.each.len() < 100);
    }

    #[test]
    fn a_page_gets_what_is_new_and_all_after_a_loss() {
        let s = Store::default();
        put(&s, ip(1), "<11>Link DOWN");
        put(&s, ip(2), "<14>link up");
        put(&s, ip(2), "no priority: link");
        let f = Filter {
            text: " Link ".into(),
            ..Filter::default()
        };
        let a = s.news(None, &f);
        assert!(a.all);
        assert_eq!(a.messages.len(), 3);
        let worse = Filter {
            severity: Some(3),
            ..Filter::default()
        };
        let texts: Vec<_> = (s.news(None, &worse).messages.iter())
            .map(|m| m.line().to_string())
            .collect();
        assert_eq!(texts, ["Link DOWN", "no priority: link"]);
        put(&s, ip(1), "<11>other");
        put(&s, ip(1), "<11>a l\u{DC}CK: LINK");
        let b = s.news(Some(a.seen), &f);
        assert!(!b.all);
        assert_eq!(b.messages.len(), 1);
        let umlaut = Filter {
            text: "l\u{FC}ck".into(),
            ..Filter::default()
        };
        assert_eq!(s.news(None, &umlaut).messages.len(), 1);
        assert!(s.news(Some(b.seen), &f).messages.is_empty());
        s.clear();
        let c = s.news(Some(b.seen), &f);
        assert!(c.all && c.messages.is_empty());
        assert_eq!(c.counts.came, 5);
    }
}
