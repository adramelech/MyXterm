//! Finding and replacing.

use crate::{Buffer, Pos, Sel};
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
