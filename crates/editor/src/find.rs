//! Finding and replacing.

use crate::{Buffer, Changed, Pos, Sel};
use regex::{Regex, RegexBuilder};
use std::ops::Range;

/// What is looked for, within one line. Always as text, never as a pattern.
#[derive(Debug, Clone)]
pub struct Query(Regex);

impl Query {
    /// `None`: nothing to look for, or too much.
    pub fn new(text: &str, match_case: bool) -> Option<Query> {
        if text.is_empty() || text.len() > 1000 {
            return None;
        }
        RegexBuilder::new(&regex::escape(text))
            .case_insensitive(!match_case)
            .build()
            .ok()
            .map(Query)
    }

    /// Where it is in a line.
    pub fn in_line<'a>(&'a self, line: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.0.find_iter(line).map(|m| m.range())
    }
}

/// How often something is in a text, line by line, so that a change counts only its own lines again.
#[derive(Debug)]
pub struct Hits {
    query: Query,
    lines: Vec<u32>,
    total: usize,
}

impl Hits {
    /// Nothing is counted yet.
    pub fn new(query: Query) -> Hits {
        Hits {
            query,
            lines: Vec::new(),
            total: 0,
        }
    }

    /// Goes through at least so many more bytes. `true`: all is counted.
    pub fn go_on(&mut self, b: &Buffer, bytes: usize) -> bool {
        let mut done = 0;
        while self.lines.len() < b.lines() {
            if done >= bytes {
                return false;
            }
            let text = b.line(self.lines.len());
            done += text.len() + 16;
            let n = self.query.in_line(text).count();
            self.total += n;
            self.lines.push(n as u32);
        }
        true
    }

    /// Some lines are others now. What is behind them stays counted.
    pub fn changed(&mut self, c: Changed, b: &Buffer) {
        if c.from >= self.lines.len() {
            return;
        }
        let old = c.old.min(self.lines.len());
        let gone: usize = self.lines[c.from..old].iter().map(|n| *n as usize).sum();
        // Not counted that far, or too much at once: from here on again.
        if c.old > self.lines.len() || c.new - c.from > 1000 {
            let rest: usize = self.lines[old..].iter().map(|n| *n as usize).sum();
            self.total -= gone + rest;
            self.lines.truncate(c.from);
            return;
        }
        let new: Vec<u32> = (c.from..c.new)
            .map(|i| self.query.in_line(b.line(i)).count() as u32)
            .collect();
        self.total = self.total - gone + new.iter().map(|n| *n as usize).sum::<usize>();
        self.lines.splice(c.from..old, new);
    }

    /// All of `b` is counted.
    pub fn counted(&self, b: &Buffer) -> bool {
        self.lines.len() >= b.lines()
    }

    /// So far.
    pub fn total(&self) -> usize {
        self.total
    }
}

impl Buffer {
    /// The next one at or after `from`, going round at the end.
    pub fn find(&self, q: &Query, from: Pos) -> Option<Sel> {
        let n = self.lines();
        (0..=n).find_map(|i| {
            let line = (from.line + i) % n;
            let hit = q.in_line(self.line(line)).find(|r| match i {
                0 => r.start >= from.col,
                _ => i < n || r.start < from.col,
            })?;
            Some(Sel::of(line, hit))
        })
    }

    /// The last one that ends at or before `from`, going round at the start.
    pub fn find_back(&self, q: &Query, from: Pos) -> Option<Sel> {
        let n = self.lines();
        (0..=n).find_map(|i| {
            let line = (from.line + n - i % n) % n;
            let hit = (q.in_line(self.line(line)))
                .filter(|r| match i {
                    0 => r.end <= from.col,
                    _ => i < n || r.end > from.col,
                })
                .last()?;
            Some(Sel::of(line, hit))
        })
    }

    /// How many there are, counted up to `most`.
    pub fn count(&self, q: &Query, most: usize) -> usize {
        (0..self.lines())
            .flat_map(|l| q.in_line(self.line(l)))
            .take(most)
            .count()
    }

    /// Whether `sel` is exactly one of them: then it may be replaced.
    pub fn is_hit(&self, q: &Query, sel: Sel) -> bool {
        let (a, b) = (sel.start(), sel.end());
        a.line == b.line
            && (q.in_line(self.line(a.line))).any(|r| r.start == a.col && r.end == b.col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counted in pieces, and after changes only where they were: always as many as counted anew.
    #[test]
    fn hits_are_counted_a_piece_at_a_time() {
        let text = "ab a\n\nba\naaa\n".repeat(50);
        let mut b = Buffer::open(text.as_bytes()).expect("a text");
        let q = || Query::new("a", false).expect("a query");
        let whole = |b: &Buffer| (0..b.lines()).map(|i| q().in_line(b.line(i)).count()).sum();
        let mut h = Hits::new(q());
        assert!(!h.go_on(&b, 100));
        assert!(h.total() > 0 && h.total() < 300);
        for (i, (from, to, new)) in [
            (Pos::new(3, 1), Pos::new(3, 2), "A\nA\nA"),
            (Pos::new(0, 0), Pos::new(9, 1), ""),
            (Pos::new(150, 0), Pos::new(151, 0), "a a"),
            (Pos::new(2, 0), Pos::new(180, 0), "a"),
            (Pos::new(0, 0), Pos::new(0, 0), &"a\n".repeat(1500)),
        ]
        .into_iter()
        .enumerate()
        {
            b.replace(from, to, new).expect("room");
            h.changed(b.take_changed().expect("changed"), &b);
            if i > 0 {
                assert!(h.go_on(&b, usize::MAX));
                let all: usize = whole(&b);
                assert_eq!(h.total(), all, "{i}");
            }
        }
    }
}
