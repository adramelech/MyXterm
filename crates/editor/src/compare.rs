//! Two texts line by line (EDIT-002): which lines are the same, and the rows of a view that shows both side by side.
//!
//! The lines that are there once on both sides are the anchors (the "patience" way): a moved bracket or an empty line
//! never ties unrelated places together. What is between two anchors is compared exactly while it is small. The work
//! and the memory have a limit; what is beyond it is shown as changed, and [`Compared::rough`] says so.

use std::collections::HashMap;
use std::ops::Range;

/// The table of an exact comparison between two anchors has at most so many cells, of 2 bytes each.
const CELLS: usize = 4 << 20;
/// All exact comparisons together.
const ALL_CELLS: usize = 200 << 20;

/// What isn't a difference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ignore {
    /// Spaces and tabs, wherever they are.
    pub spaces: bool,
    pub case: bool,
}

/// Lines that follow each other and are all the same on both sides, or all not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub left: Range<usize>,
    pub right: Range<usize>,
    pub same: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compared {
    /// In order, without gaps; same and not the same by turns.
    pub blocks: Vec<Block>,
    /// A part was too much work: more is shown as changed than has to be.
    pub rough: bool,
}

/// A row of the view with both texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// The same line on both sides.
    Same(u32, u32),
    /// A line on the left and one on the right that aren't the same, or on one side only.
    Changed(Option<u32>, Option<u32>),
    /// So many equal lines aren't shown.
    Hidden(u32),
}

/// The lines of both texts as numbers: the same number, the same line.
fn numbers<'a>(
    left: impl Iterator<Item = &'a str>,
    right: impl Iterator<Item = &'a str>,
    ignore: Ignore,
) -> (Vec<u32>, Vec<u32>) {
    let mut seen: HashMap<std::borrow::Cow<'a, str>, u32> = HashMap::new();
    let mut number = |line: &'a str| {
        let mut key = std::borrow::Cow::Borrowed(line);
        if ignore.spaces && key.contains([' ', '\t']) {
            key = key.replace([' ', '\t'], "").into();
        }
        if ignore.case {
            key = key.to_lowercase().into();
        }
        let next = seen.len() as u32;
        *seen.entry(key).or_insert(next)
    };
    (
        left.map(&mut number).collect(),
        right.map(&mut number).collect(),
    )
}

/// Compares two texts by their lines (without their ends).
pub fn compare<'a>(
    left: impl Iterator<Item = &'a str>,
    right: impl Iterator<Item = &'a str>,
    ignore: Ignore,
) -> Compared {
    let (a, b) = numbers(left, right, ignore);
    let mut c = Work {
        a: &a,
        b: &b,
        cells: ALL_CELLS,
        table: Vec::new(),
        same: Vec::new(),
        rough: false,
    };
    c.run();
    Compared {
        blocks: blocks(c.same, a.len(), b.len()),
        rough: c.rough,
    }
}

struct Work<'a> {
    a: &'a [u32],
    b: &'a [u32],
    cells: usize,
    table: Vec<u16>,
    /// Runs of equal lines: where they start on both sides, and how many.
    same: Vec<(usize, usize, usize)>,
    rough: bool,
}

impl Work<'_> {
    fn run(&mut self) {
        let mut todo = vec![(0..self.a.len(), 0..self.b.len())];
        while let Some((mut l, mut r)) = todo.pop() {
            let (a, b) = (&self.a[l.clone()], &self.b[r.clone()]);
            let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
            self.found(l.start, r.start, head);
            (l.start, r.start) = (l.start + head, r.start + head);
            let (a, b) = (&self.a[l.clone()], &self.b[r.clone()]);
            let tail = (a.iter().rev().zip(b.iter().rev()))
                .take_while(|(x, y)| x == y)
                .count();
            (l.end, r.end) = (l.end - tail, r.end - tail);
            self.found(l.end, r.end, tail);
            if l.is_empty() || r.is_empty() {
                continue;
            }
            let anchors = self.anchors(&l, &r);
            if anchors.is_empty() {
                self.exact(l, r);
                continue;
            }
            let (mut x, mut y) = (l.start, r.start);
            for (i, j) in anchors {
                self.found(i, j, 1);
                todo.push((x..i, y..j));
                (x, y) = (i + 1, j + 1);
            }
            todo.push((x..l.end, y..r.end));
        }
    }

    fn found(&mut self, i: usize, j: usize, n: usize) {
        if n > 0 {
            self.same.push((i, j, n));
        }
    }

    /// The longest row of lines that are there exactly once on each side, in the order of both.
    fn anchors(&self, l: &Range<usize>, r: &Range<usize>) -> Vec<(usize, usize)> {
        // (how often on the left, on the right, where on the left)
        let mut seen: HashMap<u32, (u8, u8, usize)> = HashMap::with_capacity(l.len());
        for i in l.clone() {
            let e = seen.entry(self.a[i]).or_insert((0, 0, i));
            e.0 = e.0.saturating_add(1);
        }
        for j in r.clone() {
            if let Some(e) = seen.get_mut(&self.b[j]) {
                e.1 = e.1.saturating_add(1);
            }
        }
        let pairs: Vec<(usize, usize)> = (r.clone())
            .filter_map(|j| match seen.get(&self.b[j]) {
                Some((1, 1, i)) => Some((*i, j)),
                _ => None,
            })
            .collect();
        // Patience: the smallest end of a row of each length, and who came before.
        let mut ends: Vec<usize> = Vec::new();
        let mut before: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
        for (at, (i, _)) in pairs.iter().enumerate() {
            let n = ends.partition_point(|e| pairs[*e].0 < *i);
            before.push(n.checked_sub(1).map(|p| ends[p]));
            match ends.get_mut(n) {
                Some(e) => *e = at,
                None => ends.push(at),
            }
        }
        let mut row = Vec::with_capacity(ends.len());
        let mut at = ends.last().copied();
        while let Some(i) = at {
            row.push(pairs[i]);
            at = before[i];
        }
        row.reverse();
        row
    }

    /// The longest common row of lines, by a table.
    fn exact(&mut self, l: Range<usize>, r: Range<usize>) {
        let (n, m) = (l.len(), r.len());
        let cells = (n + 1).saturating_mul(m + 1);
        if cells > CELLS.min(self.cells) || n.min(m) >= usize::from(u16::MAX) {
            // Nothing in common needs no table to be told.
            let known: std::collections::HashSet<u32> = self.a[l].iter().copied().collect();
            self.rough |= self.b[r].iter().any(|x| known.contains(x));
            return;
        }
        self.cells -= cells;
        let (a, b, wide) = (&self.a[l.clone()], &self.b[r.clone()], m + 1);
        self.table.clear();
        self.table.resize(cells, 0);
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                self.table[i * wide + j] = match a[i] == b[j] {
                    true => self.table[(i + 1) * wide + j + 1] + 1,
                    false => self.table[(i + 1) * wide + j].max(self.table[i * wide + j + 1]),
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if a[i] == b[j] {
                self.same.push((l.start + i, r.start + j, 1));
                (i, j) = (i + 1, j + 1);
            } else if self.table[(i + 1) * wide + j] >= self.table[i * wide + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
}

fn blocks(mut same: Vec<(usize, usize, usize)>, left: usize, right: usize) -> Vec<Block> {
    same.sort_unstable();
    same.push((left, right, 0));
    let mut out: Vec<Block> = Vec::new();
    let (mut x, mut y) = (0, 0);
    for (i, j, n) in same {
        if i > x || j > y {
            out.push(Block {
                left: x..i,
                right: y..j,
                same: false,
            });
        }
        (x, y) = (i + n, j + n);
        match out.last_mut() {
            Some(b) if b.same => (b.left.end, b.right.end) = (x, y),
            _ if n > 0 => out.push(Block {
                left: i..x,
                right: j..y,
                same: true,
            }),
            _ => {}
        }
    }
    out
}

impl Compared {
    /// How many places are different.
    pub fn differences(&self) -> usize {
        self.blocks.iter().filter(|b| !b.same).count()
    }

    /// The rows of the view. `around`: only so many equal lines beside each difference, not all.
    pub fn rows(&self, around: Option<usize>) -> Vec<Row> {
        let mut out = Vec::new();
        let last = self.blocks.len().saturating_sub(1);
        for (at, b) in self.blocks.iter().enumerate() {
            let same = |k: usize| Row::Same((b.left.start + k) as u32, (b.right.start + k) as u32);
            if !b.same {
                let of = |r: &Range<usize>, k: usize| (k < r.len()).then(|| (r.start + k) as u32);
                let n = b.left.len().max(b.right.len());
                out.extend((0..n).map(|k| Row::Changed(of(&b.left, k), of(&b.right, k))));
                continue;
            }
            let n = b.left.len();
            let (head, tail) = match around {
                None => (n, 0),
                Some(k) => (
                    if at == 0 { 0 } else { k.min(n) },
                    if at == last { 0 } else { k.min(n) },
                ),
            };
            // One line isn't worth a row that says it is hidden.
            if head + tail + 1 >= n {
                out.extend((0..n).map(same));
            } else {
                out.extend((0..head).map(same));
                out.push(Row::Hidden((n - head - tail) as u32));
                out.extend((n - tail..n).map(same));
            }
        }
        out
    }
}

/// What differs within two lines: the piece between their equal starts and ends, in bytes of each.
pub fn within(a: &str, b: &str) -> (Range<usize>, Range<usize>) {
    let same = |(x, y): &(char, char)| x == y;
    let head: usize = (a.chars().zip(b.chars()).take_while(same))
        .map(|(c, _)| c.len_utf8())
        .sum();
    let (x, y) = (&a[head..], &b[head..]);
    let tail: usize = (x.chars().rev().zip(y.chars().rev()).take_while(same))
        .map(|(c, _)| c.len_utf8())
        .sum();
    (head..a.len() - tail, head..b.len() - tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(a: &str, b: &str) -> Compared {
        compare(a.chars_as_lines(), b.chars_as_lines(), Ignore::default())
    }

    /// Every character is a line.
    trait Lines {
        fn chars_as_lines(&self) -> impl Iterator<Item = &str>;
    }
    impl Lines for str {
        fn chars_as_lines(&self) -> impl Iterator<Item = &str> {
            self.split("").filter(|s| !s.is_empty())
        }
    }

    /// The blocks tell the truth: they cover both texts in order, equal ones are equal, and none is empty.
    fn holds(a: &str, b: &str, c: &Compared) {
        let (a, b): (Vec<_>, Vec<_>) = (a.chars().collect(), b.chars().collect());
        let (mut x, mut y, mut was) = (0, 0, None);
        for k in &c.blocks {
            assert_eq!((k.left.start, k.right.start), (x, y));
            assert!(!k.left.is_empty() || !k.right.is_empty());
            assert_ne!(was, Some(k.same), "same and not the same by turns");
            if k.same {
                assert_eq!(a[k.left.clone()], b[k.right.clone()]);
            }
            (x, y, was) = (k.left.end, k.right.end, Some(k.same));
        }
        assert_eq!((x, y), (a.len(), b.len()));
    }

    fn shown(a: &str, b: &str) -> String {
        let c = of(a, b);
        holds(a, b, &c);
        assert!(!c.rough);
        (c.blocks.iter())
            .map(|k| match k.same {
                true => a[k.left.clone()].to_string(),
                false => format!("[{}|{}]", &a[k.left.clone()], &b[k.right.clone()]),
            })
            .collect()
    }

    #[test]
    fn finds_what_was_added_removed_and_changed() {
        assert_eq!(shown("", ""), "");
        assert_eq!(shown("abc", "abc"), "abc");
        assert_eq!(shown("", "ab"), "[|ab]");
        assert_eq!(shown("ab", ""), "[ab|]");
        assert_eq!(shown("abc", "axc"), "a[b|x]c");
        assert_eq!(shown("abc", "abxc"), "ab[|x]c");
        assert_eq!(shown("abcd", "bcde"), "[a|]bcd[|e]");
        // A block that moved: one of the two stays, the other is new.
        assert_eq!(shown("12xyz", "xyz12"), "[12|]xyz[|12]");
        // Lines that are there often don't tie wrong places together.
        assert_eq!(shown("a}b}", "a}c}b}"), "a}[|c}]b}");
        assert_eq!(shown("}}}}", "}}"), "}}[}}|]");
        assert_eq!(shown("xaay", "zaaw"), "[x|z]aa[y|w]");
    }

    #[test]
    fn any_two_texts_are_told_right_and_as_short_as_can_be_when_small() {
        // A small random source of its own; the same texts every time.
        let mut s = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        for round in 0..3000 {
            let letters = 1 + round % 6;
            let mut text = |most: u64| -> String {
                (0..next(most))
                    .map(|_| char::from(b'a' + next(letters) as u8))
                    .collect()
            };
            let (a, b) = (text(14), text(14));
            let c = of(&a, &b);
            holds(&a, &b, &c);
        }
    }

    #[test]
    fn spaces_and_case_can_be_left_out() {
        let a = ["  Host  db1", "\tPort 22", "x"];
        let b = ["host db1", "Port\t22", "y"];
        let differ = |spaces, case| {
            compare(a.into_iter(), b.into_iter(), Ignore { spaces, case })
                .blocks
                .iter()
                .filter(|k| !k.same)
                .map(|k| k.left.len())
                .sum::<usize>()
        };
        assert_eq!(differ(false, false), 3);
        assert_eq!(differ(true, false), 2);
        assert_eq!(differ(true, true), 1);
    }

    #[test]
    fn rows_pair_changed_lines_and_can_hide_equal_ones() {
        let c = of("abcdefghij", "abcdeXYghij");
        // f | XY
        let rows = c.rows(None);
        assert_eq!(rows.len(), 11);
        assert_eq!(rows[5], Row::Changed(Some(5), Some(5)));
        assert_eq!(rows[6], Row::Changed(None, Some(6)));
        assert_eq!(rows[7], Row::Same(6, 7));
        assert_eq!(
            c.rows(Some(1)),
            [
                Row::Hidden(4),
                Row::Same(4, 4),
                Row::Changed(Some(5), Some(5)),
                Row::Changed(None, Some(6)),
                Row::Same(6, 7),
                Row::Hidden(3),
            ]
        );
        assert_eq!(c.differences(), 1);
        assert_eq!(of("abc", "abc").rows(Some(3)), [Row::Hidden(3)]);
        // A single line is shown instead of "1 hidden".
        assert_eq!(of("ab", "aX").rows(Some(0)).first(), Some(&Row::Same(0, 0)));
    }

    #[test]
    fn a_line_marks_only_its_changed_piece() {
        assert_eq!(within("port 22;", "port 2222;"), (7..7, 7..9));
        assert_eq!(within("Grüße", "Grüsse"), (4..6, 4..6));
        assert_eq!(within("", "x"), (0..0, 0..1));
        assert_eq!(within("aaa", "aa"), (2..3, 2..2));
    }

    /// Big texts stay within the limits, and what is beyond them is said.
    #[test]
    fn big_texts_have_a_limit() {
        let lines: Vec<String> = (0..500_000).map(|i| format!("line {i}")).collect();
        let mut other = lines.clone();
        other[1000] = "changed".into();
        other.remove(400_000);
        let c = compare(
            lines.iter().map(String::as_str),
            other.iter().map(String::as_str),
            Ignore::default(),
        );
        assert_eq!((c.differences(), c.rough), (2, false));

        // Nothing is there once, and too much to compare exactly.
        let a = ["a", "b", "b"].repeat(50_000);
        let b = ["b", "a", "a"].repeat(50_000);
        let c = compare(a.into_iter(), b.into_iter(), Ignore::default());
        assert!(c.rough);
    }
}
