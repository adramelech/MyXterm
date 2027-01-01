//! asciicast v2 and v3, read line by line. The file may come from anybody: nothing in it decides how much memory is used
//! or how long something takes beyond the limits here.

use serde::de::Visitor;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::time::Duration;

/// The largest file that is played or imported.
pub const MAX_FILE: u64 = 1000 * 1000 * 1000;
/// The longest line (one event).
pub const MAX_LINE: usize = 4 * 1024 * 1024;
/// The longest header line.
const MAX_HEADER: usize = 64 * 1024;
pub const MAX_COLS: u16 = 1000;
pub const MAX_ROWS: u16 = 500;
/// Later times count as this one.
pub const MAX_TIME: Duration = Duration::from_secs(366 * 24 * 3600);
const MAX_TITLE: usize = 160;

/// Why a file can't be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Not an asciicast file.
    NotACast,
    /// asciicast version 1: one JSON document, not a stream.
    Version1,
    /// A version later than this program knows.
    Newer(u64),
    /// Over [`MAX_FILE`].
    TooLarge,
    /// A line over [`MAX_LINE`].
    LineTooLong,
    Io(String),
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Problem {
        Problem::Io(e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    pub cols: u16,
    pub rows: u16,
    /// When it was recorded, in seconds since 1970.
    pub started: Option<i64>,
    /// One printable line.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Output(String),
    Resize(u16, u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Since the start; never less than the event before.
    pub at: Duration,
    pub what: What,
}

#[derive(serde::Deserialize)]
struct RawHeader {
    version: u64,
    width: Option<u64>,
    height: Option<u64>,
    term: Option<RawTerm>,
    timestamp: Option<f64>,
    title: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawTerm {
    cols: Option<u64>,
    rows: Option<u64>,
}

fn side(n: Option<u64>, usual: u16, most: u16) -> u16 {
    let n = n.and_then(|n| u16::try_from(n.min(u64::from(most))).ok());
    n.filter(|n| *n > 0).unwrap_or(usual)
}

fn cols_rows(cols: Option<u64>, rows: Option<u64>) -> (u16, u16) {
    // The grid itself is at least two columns wide.
    (side(cols, 80, MAX_COLS).max(2), side(rows, 24, MAX_ROWS))
}

fn header(line: &[u8]) -> Result<Header, Problem> {
    let Ok(h) = serde_json::from_slice::<RawHeader>(line) else {
        return Err(Problem::NotACast);
    };
    match h.version {
        2 | 3 => {}
        1 => return Err(Problem::Version1),
        0 => return Err(Problem::NotACast),
        n => return Err(Problem::Newer(n)),
    }
    let (cols, rows) = match &h.term {
        Some(t) if h.version == 3 => cols_rows(t.cols, t.rows),
        _ => cols_rows(h.width, h.height),
    };
    let title = h
        .title
        .map(|t| myxterm_sessionlog::clean_line(t.trim(), MAX_TITLE));
    Ok(Header {
        version: h.version as u8,
        cols,
        rows,
        started: h.timestamp.filter(|t| t.is_finite()).map(|t| t as i64),
        title: title.filter(|t| !t.is_empty()),
    })
}

/// Reads a recording from its start.
pub struct Reader<R> {
    src: R,
    header: Header,
    line: Vec<u8>,
    at: Duration,
    skipped: u64,
}

impl Reader<BufReader<io::Take<File>>> {
    pub fn open(path: &Path) -> Result<Self, Problem> {
        // Asked before it is opened: opening a pipe would wait for somebody to write into it.
        let m = std::fs::metadata(path)?;
        if !m.is_file() {
            return Err(Problem::NotACast);
        }
        if m.len() > MAX_FILE {
            return Err(Problem::TooLarge);
        }
        Reader::new(BufReader::with_capacity(
            64 * 1024,
            File::open(path)?.take(MAX_FILE),
        ))
    }
}

impl<R: BufRead> Reader<R> {
    pub fn new(mut src: R) -> Result<Reader<R>, Problem> {
        let mut line = Vec::new();
        let read = read_line(&mut src, &mut line, MAX_HEADER);
        let header = match read {
            Ok(_) => header(&line),
            Err(Problem::LineTooLong) => Err(Problem::NotACast),
            Err(e) => return Err(e),
        };
        let header = match header {
            // Version 1 is one document, in one line or in many: either way no header line of ours.
            Err(Problem::NotACast) => {
                if line.trim_ascii() == b"{" {
                    let _ = src.take(200).read_to_end(&mut line);
                }
                let start: Vec<u8> = (line.iter().copied())
                    .filter(|b| !b.is_ascii_whitespace())
                    .take(13)
                    .collect();
                return Err(if start == b"{\"version\":1," {
                    Problem::Version1
                } else {
                    Problem::NotACast
                });
            }
            h => h?,
        };
        Ok(Reader {
            src,
            header,
            line,
            at: Duration::ZERO,
            skipped: 0,
        })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Lines that were no event and were passed over.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// The next event, or `None` at the end. A line that is no event is passed over; one that breaks off at the end of
    /// the file is the end.
    pub fn next_event(&mut self) -> Result<Option<Event>, Problem> {
        loop {
            if !read_line(&mut self.src, &mut self.line, MAX_LINE)? {
                return Ok(None);
            }
            let line = self.line.trim_ascii();
            if line.is_empty() || line[0] == b'#' {
                continue;
            }
            match event(line, self.header.version == 3, self.at) {
                Some((at, what)) => {
                    self.at = at;
                    if let Some(what) = what {
                        return Ok(Some(Event { at, what }));
                    }
                }
                None if self.line.ends_with(b"\n") => self.skipped += 1,
                None => return Ok(None),
            }
        }
    }
}

/// `t` seconds as the time of an event after one at `at`.
fn moved(at: Duration, t: f64, relative: bool) -> Option<Duration> {
    let t = t
        .is_finite()
        .then(|| t.clamp(0.0, MAX_TIME.as_secs_f64()))?;
    let t = Duration::from_secs_f64(t);
    let t = if relative {
        at.saturating_add(t)
    } else {
        t.max(at)
    };
    Some(t.min(MAX_TIME))
}

/// The third part of an event: the text, or nothing when it is something else (never kept, whatever its size).
struct Text(Option<String>);

impl<'de> serde::Deserialize<'de> for Text {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Text, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Text;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string") // l10n: not-ui parser message
            }
            fn visit_str<E>(self, v: &str) -> Result<Text, E> {
                Ok(Text(Some(v.to_owned())))
            }
            fn visit_string<E>(self, v: String) -> Result<Text, E> {
                Ok(Text(Some(v)))
            }
            fn visit_u64<E>(self, _: u64) -> Result<Text, E> {
                Ok(Text(None))
            }
            fn visit_i64<E>(self, _: i64) -> Result<Text, E> {
                Ok(Text(None))
            }
            fn visit_f64<E>(self, _: f64) -> Result<Text, E> {
                Ok(Text(None))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Text, E> {
                Ok(Text(None))
            }
            fn visit_unit<E>(self) -> Result<Text, E> {
                Ok(Text(None))
            }
        }
        d.deserialize_any(V)
    }
}

/// An event's time and, when it is one that is shown, what it does. `None`: no event.
fn event(line: &[u8], relative: bool, at: Duration) -> Option<(Duration, Option<What>)> {
    let (t, kind, Text(data)): (f64, String, Text) = serde_json::from_slice(line).ok()?;
    let at = moved(at, t, relative)?;
    let what = match (kind.as_str(), data) {
        ("o", Some(s)) => Some(What::Output(s)),
        ("r", Some(s)) => s.split_once('x').and_then(|(c, r)| {
            let (c, r) = cols_rows(Some(c.parse().ok()?), Some(r.parse().ok()?));
            Some(What::Resize(c, r))
        }),
        // Input, a marker, the exit status, anything later versions add: only the time counts.
        _ => None,
    };
    Some((at, what))
}

/// One line with its end into `line` (cleared first). `false`: the end of the file.
fn read_line(src: &mut impl BufRead, line: &mut Vec<u8>, most: usize) -> Result<bool, Problem> {
    line.clear();
    // Keeps what an ordinary recording needs, not what one huge line did.
    line.shrink_to(256 * 1024);
    src.take(most as u64 + 1).read_until(b'\n', line)?;
    if line.len() > most {
        return Err(Problem::LineTooLong);
    }
    Ok(!line.is_empty())
}

/// The last event's time in `tail`, the end of a version 2 file (its times count from the start).
pub(crate) fn last_time(tail: &[u8]) -> Option<Duration> {
    let whole = &tail[..tail.iter().rposition(|b| *b == b'\n')?];
    (whole.rsplit(|b| *b == b'\n').take(64))
        .find_map(|l| event(l.trim_ascii(), false, Duration::ZERO))
        .map(|(t, _)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str) -> (Vec<Event>, u64) {
        let mut r = Reader::new(text.as_bytes()).expect("header");
        let mut out = Vec::new();
        while let Some(e) = r.next_event().expect("event") {
            out.push(e);
        }
        (out, r.skipped())
    }

    fn out(ms: u64, s: &str) -> Event {
        let what = What::Output(s.into());
        let at = Duration::from_millis(ms);
        Event { at, what }
    }

    const V2: &str = "{\"version\": 2, \"width\": 80, \"height\": 24}\n";

    #[test]
    fn version_2_and_3_read_the_same() {
        let v2 = format!(
            "{V2}[0.5, \"o\", \"a\"]\n[1.0, \"i\", \"typed\"]\n[1.5, \"r\", \"100x30\"]\n[2, \"o\", \"b\"]\n"
        );
        let v3 = "{\"version\":3,\"term\":{\"cols\":80,\"rows\":24}}\n# a note\n[0.5,\"o\",\"a\"]\n[0.5,\"i\",\"typed\"]\n[0.5,\"r\",\"100x30\"]\n[0.5,\"o\",\"b\"]\n[0.1,\"x\",0]\n";
        let size = Event {
            at: Duration::from_millis(1500),
            what: What::Resize(100, 30),
        };
        let want = vec![out(500, "a"), size, out(2000, "b")];
        assert_eq!(all(&v2), (want.clone(), 0));
        assert_eq!(all(v3), (want, 0));
    }

    #[test]
    fn a_file_that_breaks_off_plays_to_its_last_whole_line() {
        let whole = format!("{V2}[0.5, \"o\", \"a\"]\n[1.0, \"o\", \"\u{20ac}b\"]\n");
        for cut in V2.len()..whole.len() {
            let mut r = Reader::new(&whole.as_bytes()[..cut]).expect("header");
            let mut n = 0;
            while r.next_event().expect("no error").is_some() {
                n += 1;
            }
            let lines = whole.as_bytes()[V2.len()..cut].iter();
            let ends = lines.filter(|b| **b == b'\n').count();
            // The line's own end may be the one byte that is missing.
            assert!(n == ends || n == ends + 1, "{cut}: {n} of {ends}");
        }
    }

    #[test]
    fn hostile_headers_and_events_are_bounded() {
        let big = "{\"version\":2,\"width\":4000000000,\"height\":99999,\"title\":\"a\\u001b]0;x\\u202e\"}\n";
        let r = Reader::new(big.as_bytes()).expect("header");
        assert_eq!((r.header().cols, r.header().rows), (MAX_COLS, MAX_ROWS));
        let title = r.header().title.clone().expect("title");
        assert!(!title.contains(['\u{1b}', '\u{202e}']), "{title:?}");
        let r = Reader::new(&b"{\"version\":2,\"width\":0}"[..]).expect("header");
        assert_eq!((r.header().cols, r.header().rows), (80, 24));

        let (events, skipped) = all(&format!(
            "{V2}[5, \"o\", \"a\"]\n[-3, \"o\", \"b\"]\n[1e300, \"o\", \"c\"]\n[1e999, \"o\", \"d\"]\nrubbish\n[1, \"r\", \"9999999x0\"]\n[1, \"r\", \"x\"]\n"
        ));
        assert_eq!(events[0], out(5000, "a"));
        assert_eq!(events[1], out(5000, "b"), "never backwards");
        assert_eq!(events[2].at, MAX_TIME);
        assert_eq!(events[3].what, What::Resize(MAX_COLS, 24));
        assert_eq!((events.len(), skipped), (4, 2));
    }

    #[test]
    fn other_files_are_refused_by_what_they_are() {
        let of = |s: &str| Reader::new(s.as_bytes()).err();
        assert_eq!(of(""), Some(Problem::NotACast));
        assert_eq!(of("hello\n"), Some(Problem::NotACast));
        assert_eq!(of(&"[".repeat(100_000)), Some(Problem::NotACast));
        assert_eq!(of("{\"version\": 4}\n"), Some(Problem::Newer(4)));
        let v1 = "{\"version\": 1, \"width\": 80, \"stdout\": []}";
        assert_eq!(of(v1), Some(Problem::Version1));
        assert_eq!(of("{\n  \"version\": 1,\n"), Some(Problem::Version1));
        let long = format!("{{\"version\": 1, \"stdout\": [{}]}}", "1,".repeat(50_000));
        assert_eq!(of(&long), Some(Problem::Version1));
        let mut r = Reader::new(V2.as_bytes().chain(BufReader::new(io::repeat(b'x')))).expect("ok");
        assert_eq!(r.next_event(), Err(Problem::LineTooLong));
    }

    #[test]
    fn the_length_is_read_from_the_end() {
        let tail = b"tail of a line\"]\n[1.5, \"o\", \"a\"]\n[2.5, \"o\", \"cut";
        assert_eq!(last_time(tail), Some(Duration::from_millis(1500)));
        assert_eq!(last_time(b"no lines"), None);
    }
}
