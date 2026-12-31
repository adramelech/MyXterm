//! Finds a text in the session logs and the recordings (SRCH-001): the newest files first, line by line, with hard
//! limits on everything, because a log may be of any size and its content comes from other computers. Reads files only,
//! follows no link, writes nothing. Blocking: not for the UI thread.

use myxterm_recording::{Problem, Reader, What};
use myxterm_sessionlog::PlainText;
use regex::bytes::{Regex, RegexBuilder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// The shortest text that is looked for.
pub const MIN_QUERY: usize = 2;
/// The most lines that are found, and those of one file.
pub const MAX_HITS: usize = 1000;
pub const MAX_PER_FILE: usize = 100;
/// The most files that are looked at: the newest.
pub const MAX_FILES: usize = 20_000;
/// Folders below the log folder.
const MAX_DEPTH: usize = 8;
/// What is looked at of one line.
const MAX_LINE: usize = 64 * 1024;
/// Characters of a found line that are shown.
const SHOWN: usize = 300;
/// Characters before the found text, in a line that is longer than [`SHOWN`].
const BEFORE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Its line in the log, from 1.
    Line(u64),
    /// Since the recording's start.
    At(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// When the file was written last.
    pub written: Option<SystemTime>,
    pub place: Place,
    /// Printable; a part of it when it is long.
    pub text: String,
}

/// How the search ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Done {
    pub files: usize,
    /// Files that couldn't be read.
    pub unread: usize,
    /// There may be more: a limit was reached.
    pub more: bool,
}

struct Found {
    path: PathBuf,
    written: Option<SystemTime>,
    cast: bool,
}

/// Regular files below `folder`. A folder that isn't there has none.
fn collect(folder: &Path, depth: usize, casts: bool, out: &mut Vec<Found>, more: &mut bool) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for e in entries.flatten() {
        if out.len() >= MAX_FILES {
            *more = true;
            return;
        }
        // The entry's own kind: a link is neither.
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                collect(&e.path(), depth + 1, casts, out, more);
            }
        } else if kind.is_file() {
            let path = e.path();
            let cast = path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case(myxterm_recording::EXTENSION));
            if cast == casts {
                let written = e.metadata().ok().and_then(|m| m.modified().ok());
                out.push(Found {
                    path,
                    written,
                    cast,
                });
            }
        }
    }
}

struct Search<'a> {
    what: Regex,
    /// Escape sequences in a log that keeps them.
    escapes: Regex,
    stop: &'a AtomicBool,
    hit: &'a mut dyn FnMut(Hit),
    hits: usize,
    done: Done,
}

impl Search<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Whether the file may have more.
    fn found(&mut self, f: &Found, here: &mut usize, place: Place, line: &[u8]) -> bool {
        let Some(m) = self.what.find(line) else {
            return true;
        };
        if *here >= MAX_PER_FILE || self.hits >= MAX_HITS {
            self.done.more = true;
            return false;
        }
        *here += 1;
        self.hits += 1;
        (self.hit)(Hit {
            path: f.path.clone(),
            written: f.written,
            place,
            text: shown(line, m.start()),
        });
        true
    }

    fn log(&mut self, f: &Found) -> io::Result<()> {
        let mut src = BufReader::with_capacity(256 * 1024, File::open(&f.path)?);
        // Something else than text, or UTF-16: not a log of MyXterm's.
        if src.fill_buf()?.iter().take(8 * 1024).any(|b| *b == 0) {
            return Ok(());
        }
        let (mut line, mut n, mut here) = (Vec::new(), 0, 0);
        loop {
            if self.stopped() || !read_line(&mut src, &mut line)? {
                return Ok(());
            }
            n += 1;
            let plain = match line.contains(&0x1b) {
                true => self.escapes.replace_all(&line, &b""[..]),
                false => (&line[..]).into(),
            };
            if !self.found(f, &mut here, Place::Line(n), &plain) {
                return Ok(());
            }
        }
    }

    fn cast(&mut self, f: &Found) -> Result<(), Problem> {
        let mut src = Reader::open(&f.path)?;
        let (mut text, mut here, mut on) = (PlainText::new(), 0, true);
        text.set_columns(src.header().cols);
        let zero = SystemTime::UNIX_EPOCH;
        let mut last = zero;
        while on && !self.stopped() {
            let Some(e) = src.next_event()? else { break };
            last = zero + e.at;
            match e.what {
                What::Output(t) => text.feed(t.as_bytes(), last, &mut |line, at| {
                    on = on && self.line_at(f, &mut here, line, at);
                }),
                What::Resize(cols, _) => text.set_columns(cols),
            }
        }
        if on && !self.stopped() {
            text.finish(last, &mut |line, at| {
                on = on && self.line_at(f, &mut here, line, at);
            });
        }
        Ok(())
    }

    fn line_at(&mut self, f: &Found, here: &mut usize, line: &str, at: SystemTime) -> bool {
        let at = at
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        self.found(f, here, Place::At(at), line.as_bytes())
    }
}

fn skip_line(src: &mut impl BufRead) -> io::Result<()> {
    loop {
        let buf = src.fill_buf()?;
        let (n, end) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), buf.is_empty()),
        };
        src.consume(n);
        if end {
            return Ok(());
        }
    }
}

/// The part of `line` that is shown: the found text at `at` is in it.
/// A found line as it is listed: printable, and cut around `at` (a place in its bytes) when it is long.
pub fn shown(line: &[u8], at: usize) -> String {
    let before = String::from_utf8_lossy(&line[..at]);
    let after = String::from_utf8_lossy(&line[at..]);
    let n = before.chars().count();
    let long = n + after.chars().take(SHOWN + 1).count() > SHOWN;
    let skip = match long {
        true => n.saturating_sub(BEFORE),
        false => 0,
    };
    let text: String = before.chars().skip(skip).chain(after.chars()).collect();
    let mut out = String::new();
    if skip > 0 {
        out.push('\u{2026}');
    }
    out.push_str(&myxterm_sessionlog::clean_line(
        &text.replace('\t', " "),
        SHOWN,
    ));
    if text.chars().nth(SHOWN).is_some() {
        out.push('\u{2026}');
    }
    out
}

/// The lines of a log around line `at`, printable and cut like a found one, and the number of the first. Fewer at the
/// file's ends.
pub fn around(path: &Path, at: u64, before: usize, after: usize) -> io::Result<(u64, Vec<String>)> {
    let escapes = escapes().map_err(|_| io::Error::from(io::ErrorKind::Other))?;
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut src = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let first = at.saturating_sub(before as u64).max(1);
    let (mut line, mut out) = (Vec::new(), Vec::new());
    for _ in 1..first {
        if src.fill_buf()?.is_empty() {
            break;
        }
        skip_line(&mut src)?;
    }
    while (out.len() as u64) <= at.saturating_sub(first) + after as u64 {
        if !read_line(&mut src, &mut line)? {
            break;
        }
        out.push(shown(&escapes.replace_all(&line, &b""[..]), 0));
    }
    Ok((first, out))
}

fn escapes() -> Result<Regex, regex::Error> {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)?|[ -/]*[0-~])")
}

/// The next line without its end, at most [`MAX_LINE`] of it. `false` at the end of the file.
fn read_line(src: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    let got = src.take(MAX_LINE as u64).read_until(b'\n', line)?;
    if got == MAX_LINE && !line.ends_with(b"\n") {
        skip_line(src)?;
    }
    while line.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        line.pop();
    }
    Ok(got > 0)
}

/// Looks for `query` in the logs in and below `logs` and in the recordings in `recordings`, without a difference between
/// capital and small letters. `hit` gets each line, the newest file's first. Ends soon after `stop` is set.
pub fn search(
    logs: Option<&Path>,
    recordings: Option<&Path>,
    query: &str,
    stop: &AtomicBool,
    hit: &mut dyn FnMut(Hit),
) -> Done {
    let query = query.trim();
    let mut done = Done::default();
    if query.chars().count() < MIN_QUERY {
        return done;
    }
    let what = RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build();
    // A query too long for the engine finds nothing.
    let (Ok(what), Ok(escapes)) = (what, escapes()) else {
        return done;
    };
    let mut files = Vec::new();
    for (folder, casts) in [(logs, false), (recordings, true)] {
        if let Some(folder) = folder {
            collect(folder, 0, casts, &mut files, &mut done.more);
        }
    }
    files.sort_by(|a, b| (b.written, &a.path).cmp(&(a.written, &b.path)));
    let mut s = Search {
        what,
        escapes,
        stop,
        hit,
        hits: 0,
        done,
    };
    for f in &files {
        if s.stopped() || s.hits >= MAX_HITS {
            break;
        }
        let read = match f.cast {
            true => s.cast(f).is_ok(),
            false => s.log(f).is_ok(),
        };
        s.done.files += 1;
        s.done.unread += usize::from(!read);
    }
    s.done.more |= s.hits >= MAX_HITS;
    s.done
}

#[cfg(test)]
mod tests;
