//! The writer thread: formats chunks, writes them, rotates at line ends, flushes and checks the file after every
//! batch, and turns every I/O error into one [`Event::Failed`](crate::Event::Failed).

use crate::plain::PlainText;
use crate::{
    Config, ENCODE_PIECE, Encoder, Event, Failure, FailureKind, Format, Queue, Shared, Timestamps,
};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Marks the writer as ended when its thread exits; a panic is reported as a failure (the session goes on).
struct Gone(Arc<Shared>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.set_gone();
        if std::thread::panicking() {
            self.0.fail(Failure {
                kind: FailureKind::Other,
                path: None,
                detail: "the log writer ended unexpectedly".into(),
            });
        }
    }
}

/// An open log file.
pub(crate) trait LogFile: Write + Send {
    /// Errors when the file is no longer reachable at its path (deleted, folder removed, replaced).
    fn check(&self) -> io::Result<()>;
    /// Makes what was written durable (at the end of a log, so its tail survives a power cut right after a quit).
    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
    fn path(&self) -> &Path;
    /// The appended file doesn't end with a line end.
    fn needs_newline(&self) -> bool {
        false
    }
    /// A one-time notice about the file (see [`Event::Note`](crate::Event::Note)).
    fn take_note(&mut self) -> Option<String> {
        None
    }
}

/// Creates log files: `part` 0 is the first file of a run, 1… the rotated ones; `fresh` starts a new run (a retry,
/// named for the current time).
pub(crate) trait Opener: Send {
    fn open(&mut self, part: u32, fresh: bool) -> io::Result<Box<dyn LogFile>>;
    /// The path a failed open was trying to create, for the failure message.
    fn target(&self) -> Option<PathBuf>;
}

/// Writes ISO 8601 line prefixes.
struct Stamper {
    mode: Timestamps,
    tz: jiff::tz::TimeZone,
}

impl Stamper {
    fn new(mode: Timestamps) -> Stamper {
        let tz = match mode {
            Timestamps::Local => jiff::tz::TimeZone::system(),
            _ => jiff::tz::TimeZone::UTC,
        };
        Stamper { mode, tz }
    }

    fn write(&self, at: SystemTime, out: &mut impl Write) -> io::Result<()> {
        let Ok(ts) = jiff::Timestamp::try_from(at) else {
            return Ok(());
        };
        match self.mode {
            Timestamps::Off => Ok(()),
            Timestamps::Utc => write!(out, "{} ", ts.strftime("%Y-%m-%dT%H:%M:%S%.3fZ")),
            Timestamps::Local => write!(
                out,
                "{} ",
                ts.to_zoned_datetime(self.tz.clone())
                    .strftime("%Y-%m-%dT%H:%M:%S%.3f%:z")
            ),
        }
    }
}

impl Stamper {
    /// Now, ISO 8601 with offset (UTC when line stamps are UTC), for header and footer lines.
    fn now_text(&self) -> String {
        let now = jiff::Timestamp::now();
        match self.mode {
            Timestamps::Utc => now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            _ => now
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%dT%H:%M:%S%:z")
                .to_string(),
        }
    }
}

/// Why a header line is written.
#[derive(Clone, Copy)]
enum Mark {
    /// The first file of a pane's log.
    Started,
    /// A later file of the same pane (reconnect) or the same file continued.
    Continued,
    /// The next file after a size rotation.
    Part(u32),
    /// A retry after a failure; `n` bytes were lost.
    Resumed(u64),
}

/// The file side, split from the plain converter so the converter's callback can borrow it.
struct Out {
    opener: Box<dyn Opener>,
    file: Option<BufWriter<Box<dyn LogFile>>>,
    path: Option<PathBuf>,
    part: u32,
    in_file: u64,
    /// Bytes written since the last successful check (lost if the check finds the file gone).
    since_check: u64,
    total: u64,
    at_line_start: bool,
    rotate: Option<u64>,
    stamps: Stamper,
    /// First error inside a batch (later writes are skipped).
    error: Option<io::Error>,
    shared: Arc<Shared>,
    /// Header and footer lines (plain only), with the session label.
    header: Option<String>,
}

impl Out {
    fn open(&mut self, part: u32, fresh: bool) -> io::Result<()> {
        let mut f = self.opener.open(part, fresh)?;
        let note = f.take_note();
        let glue = f.needs_newline();
        self.path = Some(f.path().to_path_buf());
        self.file = Some(BufWriter::with_capacity(crate::BUF_CAP, f));
        self.part = part;
        self.in_file = 0;
        self.since_check = 0;
        self.at_line_start = true;
        if let Some(n) = note {
            self.shared.emit(Event::Note(n));
        }
        if glue && self.header.is_some() {
            self.put(b"\n")?;
        }
        Ok(())
    }

    /// `=== MyXterm log · session "x" · ops@h:22 · started 2026-11-30T14:03:07+01:00 ===` (plain logs with headers).
    fn header_line(&mut self, mark: Mark) -> io::Result<()> {
        let Some(label) = self.header.clone() else {
            return Ok(());
        };
        let now = self.stamps.now_text();
        let what = match mark {
            Mark::Started => format!("started {now}"),
            Mark::Continued => format!("continued {now}"),
            Mark::Part(n) => format!("part {} · {now}", n + 1),
            Mark::Resumed(0) => format!("logging resumed {now}"),
            Mark::Resumed(n) => {
                format!("logging resumed {now} · {n} bytes received meanwhile are missing")
            }
        };
        self.end_partial_line()?;
        let line = format!("=== MyXterm log · {label} · {what} ===\n");
        self.put(line.as_bytes())
    }

    fn footer_line(&mut self) -> io::Result<()> {
        if self.header.is_none() || self.file.is_none() {
            return Ok(());
        }
        let line = format!("=== MyXterm log · ended {} ===\n", self.stamps.now_text());
        self.end_partial_line()?;
        self.put(line.as_bytes())
    }

    fn end_partial_line(&mut self) -> io::Result<()> {
        if !self.at_line_start && self.in_file > 0 {
            self.put(b"\n")?;
        }
        Ok(())
    }

    fn should_rotate(&self) -> bool {
        self.rotate.is_some_and(|l| self.in_file >= l) && self.at_line_start && self.in_file > 0
    }

    fn rotate_now(&mut self) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush()?;
            f.get_ref().check()?;
        }
        self.open(self.part + 1, false)?;
        self.header_line(Mark::Part(self.part))?;
        if let Some(p) = &self.path {
            self.shared.emit(Event::Rotated { path: p.clone() });
        }
        Ok(())
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        let Some(f) = self.file.as_mut() else {
            return Ok(());
        };
        f.write_all(bytes)?;
        let n = bytes.len() as u64;
        self.in_file += n;
        self.since_check += n;
        self.total += n;
        if let Some(&last) = bytes.last() {
            self.at_line_start = last == b'\n';
        }
        Ok(())
    }

    /// One plain line (rotation only ever happens between lines).
    fn line(&mut self, text: &str, at: SystemTime) {
        if self.error.is_some() || self.file.is_none() {
            return;
        }
        let r = (|| {
            if self.should_rotate() {
                self.rotate_now()?;
            }
            if self.stamps.mode != Timestamps::Off {
                let mut prefix = [0u8; 48];
                let mut cur = io::Cursor::new(&mut prefix[..]);
                self.stamps.write(at, &mut cur)?;
                let n = cur.position() as usize;
                self.put(&prefix[..n])?;
            }
            self.put(text.as_bytes())?;
            self.put(b"\n")
        })();
        if let Err(e) = r {
            self.error = Some(e);
        }
    }

    /// Raw bytes; with rotation on, a file ends at the first line end after the limit.
    fn raw(&mut self, mut rest: &[u8]) -> io::Result<()> {
        while !rest.is_empty() {
            if self.file.is_none() {
                return Ok(());
            }
            if self.should_rotate() {
                self.rotate_now()?;
            }
            let take = match self.rotate {
                Some(limit) if self.in_file + rest.len() as u64 >= limit => {
                    let need =
                        usize::try_from(limit.saturating_sub(self.in_file)).unwrap_or(usize::MAX);
                    let from = need.saturating_sub(1).min(rest.len());
                    match memchr::memchr(b'\n', &rest[from..]) {
                        Some(i) => from + i + 1,
                        None => rest.len(),
                    }
                }
                _ => rest.len(),
            };
            self.put(&rest[..take])?;
            rest = &rest[take..];
        }
        Ok(())
    }
}

pub(crate) struct Writer {
    format: Format,
    plain: PlainText,
    out: Out,
    /// This pane already had a log file (reconnect): the header says "continued".
    continued: bool,
    /// Another crate's format instead of `format`.
    encoder: Option<Encoded>,
}

struct Encoded {
    format: Box<dyn Encoder>,
    /// The file never grows past this.
    max: u64,
    /// What the format just wrote (kept between chunks: nothing is allocated once it has grown).
    out: Vec<u8>,
}

impl Writer {
    pub(crate) fn new(
        opener: Box<dyn Opener>,
        config: &Config,
        encoder: Option<(Box<dyn Encoder>, u64)>,
        shared: Arc<Shared>,
        label: String,
    ) -> Writer {
        let append = config.if_exists == crate::IfExists::Append;
        Writer {
            encoder: encoder.map(|(format, max)| Encoded {
                format,
                max,
                out: Vec::new(),
            }),
            continued: config.resume.is_some(),
            format: config.format,
            plain: PlainText::new(),
            out: Out {
                opener,
                file: None,
                path: None,
                part: 0,
                in_file: 0,
                since_check: 0,
                total: 0,
                at_line_start: true,
                // An appended file's size isn't this run's: size rotation is off for Append (R1 M6).
                rotate: config.rotate_bytes.filter(|n| *n > 0 && !append),
                stamps: Stamper::new(config.timestamps),
                error: None,
                shared,
                header: config.writes_header().then_some(label),
            },
        }
    }

    fn shared(&self) -> &Shared {
        &self.out.shared
    }

    pub(crate) fn run(mut self) {
        let shared = self.out.shared.clone();
        let _gone = Gone(shared.clone());
        let mark = if self.continued {
            Mark::Continued
        } else {
            Mark::Started
        };
        match self
            .out
            .open(0, false)
            .and_then(|()| self.out.header_line(mark))
            .and_then(|()| self.encode(|e, out| e.begin(out)))
        {
            Ok(()) => {
                if let Some(p) = &self.out.path {
                    self.shared().emit(Event::Opened { path: p.clone() });
                }
            }
            Err(e) => {
                let target = self.out.opener.target();
                self.shared().fail(Failure::from_io(&e, target));
            }
        }
        let mut spare = Queue::with_capacity();
        loop {
            {
                let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                while q.data.is_empty() && !shared.stopping() && !shared.retry_requested() {
                    q = shared.ready.wait(q).unwrap_or_else(|e| e.into_inner());
                }
                std::mem::swap(&mut *q, &mut spare);
            }
            self.batch(&mut spare);
            if shared.stopping() {
                // Output received before the stop still goes to the file.
                std::mem::swap(
                    &mut *shared.queue.lock().unwrap_or_else(|e| e.into_inner()),
                    &mut spare,
                );
                self.batch(&mut spare);
                break;
            }
            if shared.take_retry() && shared.is_failed() {
                self.retry();
            }
        }
        self.close();
    }

    /// Writes one swapped-out queue, flushes, checks the file and empties the buffer for the next swap.
    fn batch(&mut self, q: &mut Queue) {
        if !q.data.is_empty() {
            let n = q.marks.len();
            if n == 0 {
                self.chunk(&q.data, SystemTime::now());
            }
            for i in 0..n {
                let (off, at, size) = q.marks[i];
                let end = q.marks.get(i + 1).map_or(q.data.len(), |m| m.0);
                self.plain.set_columns(size.0);
                if self.encoder.is_some() {
                    self.encoded_chunk(&q.data[off..end], at, size);
                } else {
                    self.chunk(&q.data[off..end], at);
                }
            }
            self.end_batch();
        }
        q.clear();
        // After a burst, give the memory back (the next burst grows it again).
        if q.data.capacity() > 4 * crate::QUEUE_START {
            q.data.shrink_to(crate::QUEUE_START);
        }
    }

    /// Lets the format write, and puts what it wrote into the file. A file that would grow past its cap is finished:
    /// whole and closed, then reported.
    fn encode(&mut self, f: impl FnOnce(&mut dyn Encoder, &mut Vec<u8>)) -> io::Result<()> {
        let Some(e) = self.encoder.as_mut() else {
            return Ok(());
        };
        e.out.clear();
        f(&mut *e.format, &mut e.out);
        if self.out.in_file + e.out.len() as u64 <= e.max {
            return self.out.put(&e.out);
        }
        let Some(mut file) = self.out.file.take() else {
            return Ok(());
        };
        file.flush()?;
        file.get_ref().check()?;
        file.get_ref().sync()?;
        self.shared().emit(Event::Full {
            path: file.get_ref().path().to_path_buf(),
            bytes: self.out.in_file,
        });
        self.shared().request_stop();
        Ok(())
    }

    fn encoded_chunk(&mut self, bytes: &[u8], at: SystemTime, size: (u16, u16)) {
        for piece in bytes.chunks(ENCODE_PIECE) {
            if self.out.file.is_none() {
                return self.shared().add_unlogged(piece.len() as u64);
            }
            if let Err(e) = self.encode(|f, out| f.chunk(piece, at, size, out)) {
                self.failed(&e);
            }
        }
    }

    fn chunk(&mut self, bytes: &[u8], at: SystemTime) {
        if self.out.file.is_none() {
            self.out.shared.add_unlogged(bytes.len() as u64);
            return;
        }
        match self.format {
            Format::Raw => {
                if let Err(e) = self.out.raw(bytes) {
                    self.out.error = Some(e);
                }
            }
            Format::Plain => {
                let out = &mut self.out;
                self.plain.feed(bytes, at, &mut |l, t| out.line(l, t));
            }
        }
        if let Some(e) = self.out.error.take() {
            self.failed(&e);
        }
    }

    fn end_batch(&mut self) {
        let Some(f) = self.out.file.as_mut() else {
            return;
        };
        let r = f.flush().and_then(|()| f.get_ref().check());
        match r {
            Ok(()) => self.out.since_check = 0,
            Err(e) => {
                // What went into a file that is gone is lost too.
                self.out.shared.add_unlogged(self.out.since_check);
                self.failed(&e);
            }
        }
    }

    fn failed(&mut self, e: &io::Error) {
        let path = self.out.path.clone().or_else(|| self.out.opener.target());
        // Dropping the BufWriter tries one more flush and ignores its result: the file is already broken.
        self.out.file = None;
        self.plain.reset();
        self.out.shared.fail(Failure::from_io(e, path));
    }

    fn retry(&mut self) {
        if let Some(mut f) = self.out.file.take() {
            let _ = f.flush();
        }
        self.plain.reset();
        let lost = self.out.shared.unlogged();
        match self
            .out
            .open(0, true)
            .and_then(|()| self.out.header_line(Mark::Resumed(lost)))
        {
            Ok(()) => {
                let p = self.out.path.clone().unwrap_or_default();
                self.out.shared.resumed(p);
            }
            Err(e) => {
                let target = self.out.opener.target();
                // Still failed: say so again (the user asked).
                self.out
                    .shared
                    .emit(Event::Failed(Failure::from_io(&e, target)));
            }
        }
    }

    fn close(mut self) {
        if self.out.file.is_some()
            && let Err(e) = self.encode(|f, out| f.finish(out))
        {
            self.out.error = Some(e);
        }
        if self.out.file.is_some() && self.format == Format::Plain {
            let out = &mut self.out;
            self.plain
                .finish(SystemTime::now(), &mut |l, t| out.line(l, t));
            if self.out.error.is_none()
                && let Err(e) = self.out.footer_line()
            {
                self.out.error = Some(e);
            }
        }
        if let Some(mut f) = self.out.file.take() {
            let r = f
                .flush()
                .and_then(|()| f.get_ref().check())
                .and_then(|()| f.get_ref().sync());
            if let Err(e) = r.or(self.out.error.take().map_or(Ok(()), Err)) {
                let path = self.out.path.clone();
                self.out.shared.fail(Failure::from_io(&e, path));
            }
        }
        self.out.shared.emit(Event::Stopped {
            bytes: self.out.total,
        });
    }
}
