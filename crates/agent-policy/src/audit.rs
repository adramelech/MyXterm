//! The agents audit log (design 12, review R2-M10): hash-chained JSON Lines in `<session-log folder>/agents/`.
//!
//! **What it claims**: it detects accidental damage, truncation and partial edits. It does **not** resist a program
//! running as the user, and the agent is such a program: it can rewrite records and the chain head. [`verify`]
//! therefore reports "consistent", never "untampered". An external sink is a precondition for PROD grants (v2).
//!
//! - Every record: `v`, `seq` (monotonic across files), `ts` (UTC, milliseconds), `event`, the event's fields, and
//!   `prev`, the SHA-256 of the previous record's exact bytes including its newline. Records are at most
//!   [`RECORD_MAX`] bytes.
//! - Each file starts with a `file_start` record naming the previous file (and the bytes of a torn last line it left
//!   after a crash, if any); its `prev` is the hash of the previous file's last complete record.
//! - Single writer: only the owner-lock holder opens the log. Writes run on a dedicated thread ([`AuditWriter`]) and
//!   are synced (`sync_data`) before the caller hears "written".
//! - Fail closed: the card path needs a [`RequestRecorded`] and the send path a [`DecisionRecorded`]; both tokens are
//!   made only here, after a synced write, and cannot be cloned or built elsewhere, so "record before action" is checked
//!   by the compiler.
//! - Rotation at the next write after the UTC day changes or the file reaches [`FILE_MAX`]; never on a timer.
//!   Retention: 90 days or 1 GiB, but no file younger than 7 days is removed for size; each removal is recorded.
//! - The chain head (`chain-head.json`: file, seq, hash) is written atomically at rotation, on [`AuditLog::flush_head`]
//!   (clean shutdown) and at most every [`HEAD_INTERVAL`] while records are written; never per record.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Sub-folder of the session-log folder (beside `run-on-hosts/`).
pub const AUDIT_DIR: &str = "agents";
/// Largest record, bytes including the newline.
pub const RECORD_MAX: usize = 256 * 1024;
/// A file is rotated at the next write once it reaches this size.
pub const FILE_MAX: u64 = 16 * 1024 * 1024;
/// Longest time the head file may lag behind while records are written.
pub const HEAD_INTERVAL: Duration = Duration::from_secs(60);
/// Record format version.
pub const VERSION: u64 = 1;
const HEAD_FILE: &str = "chain-head.json";
const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const RESERVED: [&str; 5] = ["v", "seq", "ts", "event", "prev"];

/// Retention limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub days: u32,
    pub bytes: u64,
    /// Files younger than this are never removed for size.
    pub min_days_for_size: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Retention {
            days: 90,
            bytes: 1024 * 1024 * 1024,
            min_days_for_size: 7,
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn is_log_name(n: &str) -> bool {
    n.starts_with("agents-") && n.ends_with(".jsonl")
}

/// `agents-YYYYMMDDTHHMMSSZ-<seq>.jsonl`: sorts by time, then by first sequence number.
fn file_name(ts: jiff::Timestamp, seq: u64) -> String {
    format!("agents-{}-{seq:012}.jsonl", ts.strftime("%Y%m%dT%H%M%SZ"))
}

/// The UTC day a file name belongs to.
fn name_day(name: &str) -> Option<jiff::civil::Date> {
    let d = name.strip_prefix("agents-")?.get(..8)?;
    jiff::civil::Date::strptime("%Y%m%d", d).ok()
}

fn utc_day(ts: jiff::Timestamp) -> jiff::civil::Date {
    jiff::tz::Offset::UTC.to_datetime(ts).date()
}

fn list_files(dir: &Path) -> io::Result<Vec<String>> {
    let mut v: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_log_name(n))
        .collect();
    v.sort();
    Ok(v)
}

/// What the tail of the newest file says.
struct Tail {
    /// Last complete record: its seq and hash.
    last: Option<(u64, String)>,
    /// Bytes after the last newline (a torn record).
    torn: u64,
    size: u64,
}

fn read_tail(path: &Path) -> io::Result<Tail> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let window = size.min((2 * RECORD_MAX + 1) as u64);
    f.seek(SeekFrom::Start(size - window))?;
    let mut buf = Vec::with_capacity(window as usize);
    f.take(window).read_to_end(&mut buf)?;
    let Some(last_nl) = buf.iter().rposition(|b| *b == b'\n') else {
        return Ok(Tail {
            last: None,
            torn: size,
            size,
        });
    };
    let torn = (buf.len() - last_nl - 1) as u64;
    let start = buf[..last_nl]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |p| p + 1);
    if start == 0 && window < size {
        // The last record is longer than the window: not a record this writer made.
        return Ok(Tail {
            last: None,
            torn,
            size,
        });
    }
    let line = &buf[start..=last_nl];
    let seq = serde_json::from_slice::<Value>(&line[..line.len() - 1])
        .ok()
        .and_then(|v| v.get("seq").and_then(Value::as_u64));
    Ok(Tail {
        last: seq.map(|s| (s, sha256_hex(line))),
        torn,
        size,
    })
}

/// The open log (single writer).
#[derive(Debug)]
pub struct AuditLog {
    dir: PathBuf,
    retention: Retention,
    file: Option<File>,
    name: String,
    day: Option<jiff::civil::Date>,
    bytes: u64,
    /// The next record's `seq` and `prev`.
    seq: u64,
    prev: String,
    /// The current file must be closed and a new one started at the next write (torn tail, failed write, rotation).
    rotate: Option<u64>,
    head_written: Option<Instant>,
    /// Last record written: (file, seq, hash), for the head.
    last: Option<(String, u64, String)>,
}

impl AuditLog {
    /// Opens the log in `dir` (created 0700), recovering `seq` and `prev` from the tail of the newest file.
    pub fn open(dir: &Path, retention: Retention) -> io::Result<AuditLog> {
        myxterm_paths::store::ensure_private_dir(dir)?;
        let mut log = AuditLog {
            dir: dir.to_path_buf(),
            retention,
            file: None,
            name: String::new(),
            day: None,
            bytes: 0,
            seq: 0,
            prev: GENESIS.into(),
            rotate: Some(0),
            head_written: None,
            last: None,
        };
        log.recover()?;
        Ok(log)
    }

    fn recover(&mut self) -> io::Result<()> {
        self.file = None;
        let files = list_files(&self.dir)?;
        let Some(newest) = files.last() else {
            self.name.clear();
            self.rotate = Some(0);
            return Ok(());
        };
        let path = self.dir.join(newest);
        let tail = read_tail(&path)?;
        self.name = newest.clone();
        match tail.last {
            Some((seq, hash)) => {
                self.seq = seq + 1;
                self.prev = hash.clone();
                self.last = Some((newest.clone(), seq, hash));
            }
            None => {
                // Nothing readable: the chain can't continue from it. Verify reports the break.
                self.prev = "unknown".into();
            }
        }
        let readable = self.last.as_ref().is_some_and(|(n, _, _)| n == newest);
        if tail.torn > 0 || !readable {
            self.rotate = Some(tail.torn);
        } else {
            self.file = Some(OpenOptions::new().append(true).open(&path)?);
            self.day = name_day(newest);
            self.bytes = tail.size;
            self.rotate = None;
        }
        Ok(())
    }

    /// The next record's sequence number.
    pub fn next_seq(&self) -> u64 {
        self.seq
    }

    fn encode(
        &self,
        ts: jiff::Timestamp,
        event: &str,
        fields: &Map<String, Value>,
    ) -> io::Result<Vec<u8>> {
        let mut m = Map::new();
        m.insert("v".into(), VERSION.into());
        m.insert("seq".into(), self.seq.into());
        m.insert(
            "ts".into(),
            ts.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string().into(),
        );
        m.insert("event".into(), event.into());
        for (k, v) in fields {
            if RESERVED.contains(&k.as_str()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "reserved audit field",
                ));
            }
            m.insert(k.clone(), v.clone());
        }
        m.insert("prev".into(), self.prev.clone().into());
        let mut line = serde_json::to_vec(&Value::Object(m))?;
        line.push(b'\n');
        if line.len() > RECORD_MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "audit record too large",
            ));
        }
        Ok(line)
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("no audit file"))?;
        let r = f.write_all(line).and_then(|()| f.sync_data());
        if let Err(e) = r {
            // Whatever reached the disk is a torn line now; the next write starts a new file after recovery.
            self.file = None;
            let _ = self.recover();
            return Err(e);
        }
        self.bytes += line.len() as u64;
        let hash = sha256_hex(line);
        self.last = Some((self.name.clone(), self.seq, hash.clone()));
        self.prev = hash;
        self.seq += 1;
        Ok(())
    }

    fn start_file(&mut self, ts: jiff::Timestamp, torn: u64) -> io::Result<()> {
        let previous = (!self.name.is_empty()).then(|| self.name.clone());
        let name = file_name(ts, self.seq);
        let path = self.dir.join(&name);
        let mut o = OpenOptions::new();
        o.append(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let file = o.open(&path)?;
        self.file = Some(file);
        self.name = name;
        self.day = Some(utc_day(ts));
        self.bytes = 0;
        let mut fields = Map::new();
        fields.insert("previous_file".into(), previous.into());
        if torn > 0 {
            fields.insert("torn_bytes".into(), torn.into());
        }
        let line = self.encode(ts, "file_start", &fields)?;
        self.write_line(&line)?;
        self.rotate = None;
        self.write_head()?;
        self.prune(ts)?;
        Ok(())
    }

    /// Appends one record now. Returns its `seq` once it is on disk.
    pub fn append(&mut self, event: &str, fields: &Map<String, Value>) -> io::Result<u64> {
        self.append_at(jiff::Timestamp::now(), event, fields)
    }

    /// [`AuditLog::append`] with an explicit time (tests, and the writer thread's clock).
    pub fn append_at(
        &mut self,
        ts: jiff::Timestamp,
        event: &str,
        fields: &Map<String, Value>,
    ) -> io::Result<u64> {
        if let Some(torn) = self.rotate {
            self.start_file(ts, torn)?;
        } else if self.day != Some(utc_day(ts)) || self.bytes >= FILE_MAX {
            self.start_file(ts, 0)?;
        }
        let line = self.encode(ts, event, fields)?;
        let seq = self.seq;
        self.write_line(&line)?;
        if self
            .head_written
            .is_none_or(|t| t.elapsed() >= HEAD_INTERVAL)
        {
            self.write_head()?;
        }
        Ok(seq)
    }

    fn write_head(&mut self) -> io::Result<()> {
        let Some((file, seq, hash)) = &self.last else {
            return Ok(());
        };
        let body = serde_json::json!({ "file": file, "seq": seq, "hash": hash });
        myxterm_paths::store::write_atomic(
            &self.dir.join(HEAD_FILE),
            body.to_string().as_bytes(),
            false,
        )?;
        self.head_written = Some(Instant::now());
        Ok(())
    }

    /// Writes the chain head now (clean shutdown, service stop).
    pub fn flush_head(&mut self) -> io::Result<()> {
        self.write_head()
    }

    /// Removes files past retention, oldest first, recording each removal. Never the current file; never a file younger
    /// than `min_days_for_size` for size.
    fn prune(&mut self, now: jiff::Timestamp) -> io::Result<()> {
        let today = utc_day(now);
        let files = list_files(&self.dir)?;
        let mut sizes: Vec<(String, u64)> = files
            .iter()
            .filter(|n| **n != self.name)
            .filter_map(|n| {
                std::fs::metadata(self.dir.join(n))
                    .ok()
                    .map(|m| (n.clone(), m.len()))
            })
            .collect();
        let mut total: u64 = sizes.iter().map(|(_, s)| s).sum::<u64>() + self.bytes;
        let mut removed = Vec::new();
        sizes.retain(|(n, s)| {
            let age = name_day(n).map(|d| (today - d).get_days()).unwrap_or(0);
            let too_old = age > i32::try_from(self.retention.days).unwrap_or(i32::MAX);
            let too_big = total > self.retention.bytes
                && age >= i32::try_from(self.retention.min_days_for_size).unwrap_or(i32::MAX);
            if too_old || too_big {
                removed.push(n.clone());
                total = total.saturating_sub(*s);
                false
            } else {
                true
            }
        });
        for n in removed {
            let path = self.dir.join(&n);
            let last = read_tail(&path).ok().and_then(|t| t.last);
            std::fs::remove_file(&path)?;
            let mut fields = Map::new();
            fields.insert("file".into(), n.into());
            fields.insert(
                "last_hash".into(),
                last.map(|(_, h)| h).unwrap_or_default().into(),
            );
            let line = self.encode(now, "file_pruned", &fields)?;
            self.write_line(&line)?;
        }
        Ok(())
    }
}

/// What [`verify`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every record chains to the one before; the head matches. Not a claim that nothing was rewritten.
    Consistent,
    /// A record does not chain, is malformed, or a file does not name its predecessor.
    Broken {
        file: String,
        line: u64,
        reason: String,
    },
    /// The stored head points beyond the last record: records were removed from the end.
    Truncated { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub verdict: Verdict,
    pub files: usize,
    pub records: u64,
    /// Records written after the stored head (normal after a crash).
    pub beyond_head: u64,
    /// The oldest file names a predecessor that was pruned.
    pub starts_after_prune: bool,
}

/// The last `n` complete records in `dir`, oldest first, for the Agents page's viewer (review 3e S7). Reads at most
/// `2 * RECORD_MAX + 1` bytes from the end of the newest file, so one record of any allowed length is whole, and the
/// tail of the file before it when that holds fewer than `n` (just after a rotation). Opens regular files only, never
/// a FIFO or a link put there.
pub fn recent(dir: &Path, n: usize) -> io::Result<Vec<String>> {
    let mut names = list_files(dir)?;
    let mut out: Vec<String> = Vec::new();
    while out.len() < n {
        let Some(name) = names.pop() else {
            break;
        };
        let mut lines = tail_lines(&dir.join(name))?;
        lines.extend(out);
        out = lines;
    }
    let skip = out.len().saturating_sub(n);
    Ok(out.split_off(skip))
}

fn tail_lines(path: &Path) -> io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let window = (2 * RECORD_MAX + 1) as u64;
    let from = len.saturating_sub(window);
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(window).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.split('\n').collect();
    // A partial first line (the read began mid-record) and the torn or empty last one are not records.
    if from > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines.pop();
    Ok(lines.into_iter().map(str::to_string).collect())
}

/// Verifies the chain in `dir`. Reads each file line by line (bounded), never whole.
pub fn verify(dir: &Path) -> io::Result<VerifyReport> {
    let files = list_files(dir)?;
    let mut report = VerifyReport {
        verdict: Verdict::Consistent,
        files: files.len(),
        records: 0,
        beyond_head: 0,
        starts_after_prune: false,
    };
    let mut expect_prev: Option<String> = None;
    let mut expect_seq: Option<u64> = None;
    let mut pending_torn: Option<u64> = None;
    let mut last_seq_hash: Option<(u64, String)> = None;
    let head: Option<(u64, String)> = std::fs::read(dir.join(HEAD_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|h| {
            Some((
                h.get("seq")?.as_u64()?,
                h.get("hash")?.as_str()?.to_string(),
            ))
        });
    let mut at_head: Option<String> = None;
    let broken = |file: &str, line: u64, reason: &str| Verdict::Broken {
        file: file.to_string(),
        line,
        reason: reason.to_string(),
    };
    for (fi, name) in files.iter().enumerate() {
        let mut r = BufReader::new(File::open(dir.join(name))?);
        let mut lineno = 0u64;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = r
                .by_ref()
                .take((RECORD_MAX + 1) as u64)
                .read_until(b'\n', &mut buf)?;
            if n == 0 {
                break;
            }
            lineno += 1;
            if buf.last() != Some(&b'\n') {
                // A torn record: allowed only as the very end of a file, and only if the next file says so.
                let mut rest = [0u8; 1];
                if buf.len() > RECORD_MAX || r.read(&mut rest)? > 0 {
                    report.verdict = broken(name, lineno, "record too long");
                    return Ok(report);
                }
                if fi + 1 == files.len() {
                    // The writer will start a new file that names it; nothing written after yet.
                    break;
                }
                pending_torn = Some(buf.len() as u64);
                break;
            }
            let Ok(Value::Object(rec)) = serde_json::from_slice::<Value>(&buf[..buf.len() - 1])
            else {
                report.verdict = broken(name, lineno, "not a JSON record");
                return Ok(report);
            };
            let seq = rec.get("seq").and_then(Value::as_u64);
            let prev = rec.get("prev").and_then(Value::as_str);
            let (Some(seq), Some(prev)) = (seq, prev) else {
                report.verdict = broken(name, lineno, "missing seq or prev");
                return Ok(report);
            };
            if rec.get("v").and_then(Value::as_u64) != Some(VERSION) {
                report.verdict = broken(name, lineno, "unknown record version");
                return Ok(report);
            }
            if lineno == 1 {
                if rec.get("event").and_then(Value::as_str) != Some("file_start") {
                    report.verdict = broken(name, lineno, "file does not start with file_start");
                    return Ok(report);
                }
                let previous = rec.get("previous_file").and_then(Value::as_str);
                let torn = rec.get("torn_bytes").and_then(Value::as_u64).unwrap_or(0);
                if fi == 0 {
                    report.starts_after_prune = previous.is_some();
                    if previous.is_none() && prev != GENESIS {
                        report.verdict =
                            broken(name, lineno, "first file does not start the chain");
                        return Ok(report);
                    }
                } else {
                    if previous != Some(files[fi - 1].as_str()) {
                        report.verdict = broken(name, lineno, "file does not name its predecessor");
                        return Ok(report);
                    }
                    if torn != pending_torn.take().unwrap_or(0) {
                        report.verdict = broken(name, lineno, "torn bytes do not match");
                        return Ok(report);
                    }
                }
            }
            if let Some(e) = &expect_prev
                && e != prev
            {
                report.verdict = broken(name, lineno, "record does not chain to the one before");
                return Ok(report);
            }
            if let Some(s) = expect_seq
                && s != seq
            {
                report.verdict = broken(name, lineno, "sequence gap");
                return Ok(report);
            }
            let hash = sha256_hex(&buf);
            if head.as_ref().is_some_and(|(hs, _)| *hs == seq) {
                at_head = Some(hash.clone());
            }
            expect_prev = Some(hash.clone());
            expect_seq = Some(seq + 1);
            last_seq_hash = Some((seq, hash));
            report.records += 1;
        }
        if pending_torn.is_some() && fi + 1 == files.len() {
            report.verdict = broken(name, lineno, "torn record");
            return Ok(report);
        }
    }
    // The head.
    if let Some((hseq, hhash)) = head {
        let last = last_seq_hash.as_ref().map(|(s, _)| *s);
        if last.is_none_or(|l| hseq > l) {
            report.verdict = Verdict::Truncated {
                reason: "the stored head points beyond the last record".into(),
            };
            return Ok(report);
        }
        match at_head {
            Some(h) if h == hhash => {}
            Some(_) => {
                report.verdict = broken(HEAD_FILE, 0, "the record at the head was changed");
                return Ok(report);
            }
            None if !report.starts_after_prune => {
                report.verdict = broken(HEAD_FILE, 0, "the head names a missing record");
                return Ok(report);
            }
            None => {}
        }
        report.beyond_head = last.unwrap_or(0) - hseq;
    }
    Ok(report)
}

/// Proof that a request record is on disk. Required by the code that shows an approval card. Not `Clone`; made only
/// by [`AuditWriter`].
#[derive(Debug)]
pub struct RequestRecorded {
    request: u64,
    seq: u64,
}

impl RequestRecorded {
    pub fn request(&self) -> u64 {
        self.request
    }

    /// The record's sequence number.
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// Proof that an approval decision is on disk. Required by the code that sends bytes or opens a connection.
#[derive(Debug)]
pub struct DecisionRecorded {
    request: u64,
    seq: u64,
}

impl DecisionRecorded {
    pub fn request(&self) -> u64 {
        self.request
    }

    /// The record's sequence number.
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// Proof that the human's "Check the file" click is on disk (design MCP_SCRIPT_FILES 4). Required by the code that
/// connects to read the file; the request's own token stays with the request, which is still undecided.
#[derive(Debug)]
pub struct CheckRecorded {
    seq: u64,
}

impl CheckRecorded {
    /// The record's sequence number.
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// The decision being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Approved by the human on a card.
    ApprovedByUser,
    /// Approved by an exact-repeat window (window id, run number).
    ApprovedByWindow { window: u64, run: u32 },
}

type Done<T> = Box<dyn FnOnce(io::Result<T>) + Send>;

enum Job {
    Append {
        event: String,
        fields: Map<String, Value>,
        done: Done<u64>,
    },
    FlushHead {
        done: Done<()>,
    },
}

/// The writer thread: one at a time, bounded queue. If the queue is full the caller gets an error at once (the action
/// then does not happen).
pub struct AuditWriter {
    tx: Option<mpsc::SyncSender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(feature = "test-hooks")]
    hooks: std::sync::Arc<TestHooks>,
}

/// Test-only controls of the writer thread (feature `test-hooks`).
#[cfg(feature = "test-hooks")]
#[derive(Default)]
pub struct TestHooks {
    /// The writer takes this lock before each job: a test that holds it stalls every write.
    pub hold: std::sync::Mutex<()>,
    /// Every record from now on fails, as on a full disk.
    pub fail: std::sync::atomic::AtomicBool,
}

/// Jobs waiting for the writer thread.
const QUEUE: usize = 256;

fn closed<T>() -> io::Result<T> {
    Err(io::Error::other("the audit writer is not running"))
}

impl AuditWriter {
    pub fn spawn(mut log: AuditLog) -> io::Result<AuditWriter> {
        let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE);
        #[cfg(feature = "test-hooks")]
        let hooks = std::sync::Arc::new(TestHooks::default());
        #[cfg(feature = "test-hooks")]
        let thread_hooks = hooks.clone();
        let thread = std::thread::Builder::new()
            .name("agents-audit".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    #[cfg(feature = "test-hooks")]
                    let job = {
                        drop(thread_hooks.hold.lock());
                        if thread_hooks.fail.load(std::sync::atomic::Ordering::SeqCst) {
                            match job {
                                Job::Append { done, .. } => done(Err(io::Error::other("test"))),
                                Job::FlushHead { done } => done(Err(io::Error::other("test"))),
                            }
                            continue;
                        }
                        job
                    };
                    match job {
                        Job::Append {
                            event,
                            fields,
                            done,
                        } => done(log.append(&event, &fields)),
                        Job::FlushHead { done } => done(log.flush_head()),
                    }
                }
                let _ = log.flush_head();
            })?;
        Ok(AuditWriter {
            tx: Some(tx),
            thread: Some(thread),
            #[cfg(feature = "test-hooks")]
            hooks,
        })
    }

    /// The writer's test controls (feature `test-hooks`).
    #[cfg(feature = "test-hooks")]
    pub fn test_hooks(&self) -> std::sync::Arc<TestHooks> {
        self.hooks.clone()
    }

    fn submit(&self, job: Job) -> Result<(), Job> {
        match &self.tx {
            Some(tx) => tx.try_send(job).map_err(|e| match e {
                mpsc::TrySendError::Full(j) | mpsc::TrySendError::Disconnected(j) => j,
            }),
            None => Err(job),
        }
    }

    /// Any record; `done` runs on the writer thread with its `seq`.
    pub fn record(
        &self,
        event: &str,
        fields: Map<String, Value>,
        done: impl FnOnce(io::Result<u64>) + Send + 'static,
    ) {
        let job = Job::Append {
            event: event.to_string(),
            fields,
            done: Box::new(done),
        };
        if let Err(Job::Append { done, .. }) = self.submit(job) {
            done(closed());
        }
    }

    /// A request record (`command_requested`, `connection_requested`). Its token lets the card be shown.
    pub fn record_request(
        &self,
        request: u64,
        event: &str,
        mut fields: Map<String, Value>,
        done: impl FnOnce(io::Result<RequestRecorded>) + Send + 'static,
    ) {
        fields.insert("request".into(), request.into());
        self.record(event, fields, move |r| {
            done(r.map(|seq| RequestRecorded { request, seq }))
        });
    }

    /// The human's click on "Check the file": a sign-in to read one file, not an approval.
    pub fn record_check(
        &self,
        fields: Map<String, Value>,
        done: impl FnOnce(io::Result<CheckRecorded>) + Send + 'static,
    ) {
        self.record("file_check_approved", fields, move |r| {
            done(r.map(|seq| CheckRecorded { seq }))
        });
    }

    /// An approval decision; consumes the request token. Its token lets bytes be sent or a connection be opened.
    pub fn record_approval(
        &self,
        token: RequestRecorded,
        decision: Decision,
        mut fields: Map<String, Value>,
        done: impl FnOnce(io::Result<DecisionRecorded>) + Send + 'static,
    ) {
        let request = token.request;
        fields.insert("request".into(), request.into());
        match decision {
            Decision::ApprovedByUser => {
                fields.insert("by".into(), "user".into());
            }
            Decision::ApprovedByWindow { window, run } => {
                fields.insert("by".into(), "repeat_window".into());
                fields.insert("window".into(), window.into());
                fields.insert("run".into(), run.into());
            }
        }
        self.record("approved", fields, move |r| {
            done(r.map(|seq| DecisionRecorded { request, seq }))
        });
    }

    /// Writes the head now.
    pub fn flush_head(&self, done: impl FnOnce(io::Result<()>) + Send + 'static) {
        if let Err(Job::FlushHead { done }) = self.submit(Job::FlushHead {
            done: Box::new(done),
        }) {
            done(closed());
        }
    }
}

impl Drop for AuditWriter {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The audit folder under the session-log folder.
pub fn dir_in(session_logs: &Path) -> PathBuf {
    session_logs.join(AUDIT_DIR)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> jiff::Timestamp {
        s.parse().unwrap()
    }

    fn fields(k: &str, v: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert(k.into(), v.into());
        m
    }

    fn write_some(dir: &Path, n: u64, at: &str) -> AuditLog {
        let mut log = AuditLog::open(dir, Retention::default()).unwrap();
        for i in 0..n {
            log.append_at(
                ts(at),
                "command_requested",
                &fields("command", &format!("echo {i}")),
            )
            .unwrap();
        }
        log
    }

    /// The viewer reads only the tail: the last records, oldest first, whole lines only, even past 64 KiB.
    #[test]
    fn recent_reads_the_last_whole_records() {
        let d = tempfile::tempdir().unwrap();
        assert!(recent(d.path(), 5).unwrap().is_empty());
        let mut log = AuditLog::open(d.path(), Retention::default()).unwrap();
        let pad = "x".repeat(300);
        for i in 0..400 {
            log.append_at(
                ts("2026-12-19T10:00:00Z"),
                "command_requested",
                &fields("command", &format!("echo {i} {pad}")),
            )
            .unwrap();
        }
        let r = recent(d.path(), 3).unwrap();
        assert_eq!(r.len(), 3);
        for (line, i) in r.iter().zip(397..400) {
            let v: Value = serde_json::from_str(line).expect("a whole record");
            assert!(
                v["command"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("echo {i} "))
            );
        }
        assert!(
            recent(d.path(), 1000).unwrap().len() <= 401,
            "at most what the files hold"
        );
    }

    /// Review 3e S7: a record longer than 64 KiB is still read whole, and just after a rotation the records before it
    /// come from the previous file.
    #[test]
    fn recent_reads_a_long_record_and_across_a_rotation() {
        let d = tempfile::tempdir().unwrap();
        let mut log = AuditLog::open(d.path(), Retention::default()).unwrap();
        log.append_at(ts("2026-12-19T10:00:00Z"), "x", &fields("a", "1"))
            .unwrap();
        let long = "y".repeat(100 * 1024);
        log.append_at(ts("2026-12-19T10:00:01Z"), "big", &fields("command", &long))
            .unwrap();
        let r = recent(d.path(), 1).unwrap();
        assert_eq!(r.len(), 1);
        assert!(r[0].contains(&long));
        log.append_at(ts("2026-12-20T00:00:01Z"), "next_day", &Map::new())
            .unwrap();
        let r = recent(d.path(), 4).unwrap();
        assert!(r.iter().any(|l| l.contains("\"big\"")), "{}", r.len());
        assert!(r.last().unwrap().contains("next_day"));
    }

    #[test]
    fn a_fresh_chain_verifies_and_continues_across_reopen_and_days() {
        let d = tempfile::tempdir().unwrap();
        let mut log = write_some(d.path(), 5, "2026-12-19T10:00:00Z");
        log.flush_head().unwrap();
        drop(log);
        let mut log = AuditLog::open(d.path(), Retention::default()).unwrap();
        assert_eq!(log.next_seq(), 6);
        log.append_at(ts("2026-12-20T00:00:01Z"), "x", &Map::new())
            .unwrap();
        log.flush_head().unwrap();
        let r = verify(d.path()).unwrap();
        assert_eq!(r.verdict, Verdict::Consistent, "{r:?}");
        assert_eq!(r.files, 2);
        assert_eq!(r.records, 8); // 2 file_start + 6
        assert_eq!(r.beyond_head, 0);
    }

    #[test]
    fn edit_deletion_and_truncation_are_detected() {
        let d = tempfile::tempdir().unwrap();
        let mut log = write_some(d.path(), 4, "2026-12-19T10:00:00Z");
        log.flush_head().unwrap();
        drop(log);
        let name = list_files(d.path()).unwrap().pop().unwrap();
        let path = d.path().join(&name);
        let orig = std::fs::read_to_string(&path).unwrap();

        // Edit.
        std::fs::write(&path, orig.replace("echo 2", "echo 9")).unwrap();
        assert!(matches!(
            verify(d.path()).unwrap().verdict,
            Verdict::Broken { .. }
        ));
        // Deletion of a middle record.
        let lines: Vec<&str> = orig.split_inclusive('\n').collect();
        let without: String = lines
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 2)
            .map(|(_, l)| *l)
            .collect();
        std::fs::write(&path, without).unwrap();
        assert!(matches!(
            verify(d.path()).unwrap().verdict,
            Verdict::Broken { .. }
        ));
        // Truncation at the end (head beyond the last record).
        let cut: String = lines[..lines.len() - 1].concat();
        std::fs::write(&path, cut).unwrap();
        assert!(matches!(
            verify(d.path()).unwrap().verdict,
            Verdict::Truncated { .. }
        ));
        // Restored: consistent again.
        std::fs::write(&path, &orig).unwrap();
        assert_eq!(verify(d.path()).unwrap().verdict, Verdict::Consistent);
    }

    #[test]
    fn a_crash_leaves_records_beyond_the_head_and_a_torn_line_starts_a_new_file() {
        let d = tempfile::tempdir().unwrap();
        let mut log = write_some(d.path(), 2, "2026-12-19T10:00:00Z");
        log.flush_head().unwrap();
        for i in 0..3 {
            log.append_at(
                ts("2026-12-19T10:00:00Z"),
                "e",
                &fields("i", &i.to_string()),
            )
            .unwrap();
        }
        // Crash: no head flush; then a torn half record.
        drop(log);
        let name = list_files(d.path()).unwrap().pop().unwrap();
        // The head was written by the first append of this run? Force a stale head by rewriting it to an older seq.
        let text = std::fs::read(d.path().join(&name)).unwrap();
        let lines: Vec<&[u8]> = text.split_inclusive(|b| *b == b'\n').collect();
        let h2 = sha256_hex(lines[2]);
        let head = serde_json::json!({"file": name, "seq": 2, "hash": h2});
        std::fs::write(d.path().join(HEAD_FILE), head.to_string()).unwrap();
        let r = verify(d.path()).unwrap();
        assert_eq!(r.verdict, Verdict::Consistent);
        assert_eq!(r.beyond_head, 3);

        let mut f = OpenOptions::new()
            .append(true)
            .open(d.path().join(&name))
            .unwrap();
        f.write_all(b"{\"v\":1,\"seq\":6,\"ev").unwrap();
        drop(f);
        // Still consistent before anything follows it.
        assert_eq!(verify(d.path()).unwrap().verdict, Verdict::Consistent);
        let mut log = AuditLog::open(d.path(), Retention::default()).unwrap();
        log.append_at(ts("2026-12-19T10:05:00Z"), "after_crash", &Map::new())
            .unwrap();
        log.flush_head().unwrap();
        let r = verify(d.path()).unwrap();
        assert_eq!(r.verdict, Verdict::Consistent, "{r:?}");
        assert_eq!(r.files, 2);
    }

    #[test]
    fn rotation_by_size_and_retention_with_prune_records() {
        let d = tempfile::tempdir().unwrap();
        let mut log = AuditLog::open(
            d.path(),
            Retention {
                days: 90,
                bytes: 1,
                min_days_for_size: 7,
            },
        )
        .unwrap();
        log.append_at(ts("2026-11-01T10:00:00Z"), "old", &Map::new())
            .unwrap();
        log.append_at(ts("2026-12-18T10:00:00Z"), "recent", &Map::new())
            .unwrap();
        log.append_at(ts("2026-12-19T10:00:00Z"), "today", &Map::new())
            .unwrap();
        // The November file was over the size budget and older than 7 days: removed and recorded.
        let files = list_files(d.path()).unwrap();
        assert_eq!(files.len(), 2, "{files:?}");
        let r = verify(d.path()).unwrap();
        assert_eq!(r.verdict, Verdict::Consistent, "{r:?}");
        assert!(r.starts_after_prune);
        let all: String = files
            .iter()
            .map(|f| std::fs::read_to_string(d.path().join(f)).unwrap())
            .collect();
        assert!(all.contains("file_pruned"));
    }

    #[test]
    fn reserved_and_oversized_records_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let mut log = AuditLog::open(d.path(), Retention::default()).unwrap();
        assert!(log.append("x", &fields("seq", "1")).is_err());
        let big = "x".repeat(RECORD_MAX);
        assert!(log.append("x", &fields("command", &big)).is_err());
        assert!(log.append("ok", &Map::new()).is_ok());
    }

    #[test]
    fn the_writer_thread_hands_out_tokens_only_after_writing() {
        let d = tempfile::tempdir().unwrap();
        let log = AuditLog::open(d.path(), Retention::default()).unwrap();
        let w = AuditWriter::spawn(log).unwrap();
        let (tx, rx) = mpsc::channel();
        w.record_request(
            7,
            "command_requested",
            fields("command", "uptime"),
            move |r| tx.send(r).unwrap(),
        );
        let token = rx.recv().unwrap().unwrap();
        assert_eq!(token.request(), 7);
        let (tx, rx) = mpsc::channel();
        w.record_approval(
            token,
            Decision::ApprovedByWindow { window: 3, run: 2 },
            Map::new(),
            move |r| tx.send(r).unwrap(),
        );
        let d2 = rx.recv().unwrap().unwrap();
        assert_eq!(d2.request(), 7);
        drop(w);
        let r = verify(d.path()).unwrap();
        assert_eq!(r.verdict, Verdict::Consistent);
        let text =
            std::fs::read_to_string(d.path().join(list_files(d.path()).unwrap().pop().unwrap()))
                .unwrap();
        assert!(text.contains("\"by\":\"repeat_window\""));
    }

    #[cfg(unix)]
    #[test]
    fn files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("agents");
        let mut log = AuditLog::open(&dir, Retention::default()).unwrap();
        log.append("x", &Map::new()).unwrap();
        log.flush_head().unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for f in std::fs::read_dir(&dir).unwrap() {
            let m = f.unwrap().metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o600);
        }
    }
}
