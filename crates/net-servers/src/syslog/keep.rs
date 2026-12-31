//! Messages as text: Save, and "also write to a file". One line for each message, whatever a sender put into it. The
//! file is new, and only for this person: messages can hold passwords and keys.

use super::parse::{Message, SEVERITIES};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

/// "Also write to a file" stops here, and says so in the file.
pub const MAX_FILE: u64 = 1 << 30;
/// Messages waiting for a slow disk; more are left out, and the file says how many.
const WAITING: usize = 8192;

fn new_file(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    o.open(path)
}

/// The time as RFC 3339 in UTC, to the millisecond.
pub(super) fn utc(t: std::time::SystemTime) -> String {
    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
    let (year, month, day, h, m, s) = crate::listing::date(secs);
    format!(
        "{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{:03}Z",
        d.subsec_millis()
    )
}

/// One message as a line of text.
pub fn line_of(m: &Message) -> String {
    let severity = m.severity.map_or("-", |s| SEVERITIES[usize::from(s & 7)]);
    let cut = if m.cut { " [cut]" } else { "" };
    format!(
        "{} {} {severity} {}{cut}",
        utc(m.came),
        crate::doors::named(m.from),
        m.line()
    )
}

/// A field no table program takes for a formula, or for two fields.
fn field(s: &str) -> String {
    let guard = s.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let s = s.replace('"', "\"\"");
    format!("\"{}{s}\"", if guard { "'" } else { "" })
}

/// Writes `messages` as lines, or as a table (CSV).
pub fn write_all(f: &mut impl Write, csv: bool, messages: &[Arc<Message>]) -> io::Result<()> {
    if csv {
        writeln!(f, "time,from,facility,severity,host,program,text")?;
    }
    for m in messages {
        if !csv {
            writeln!(f, "{}", line_of(m))?;
            continue;
        }
        let severity = m.severity.map_or("", |s| SEVERITIES[usize::from(s & 7)]);
        let from = crate::doors::named(m.from);
        let facility = m.facility().unwrap_or("");
        let line = [
            &utc(m.came),
            &from,
            facility,
            severity,
            m.host(),
            m.program(),
            m.text(),
        ]
        .map(field)
        .join(",");
        writeln!(f, "{line}")?;
    }
    Ok(())
}

/// A thread of its own writes, so a slow disk holds up nobody. It ends when this is dropped.
pub(super) struct Keep {
    to: SyncSender<Arc<Message>>,
    lost: std::sync::atomic::AtomicU64,
}

impl Keep {
    pub fn open(path: PathBuf) -> io::Result<Keep> {
        Self::open_with(path, MAX_FILE)
    }

    fn open_with(path: PathBuf, most: u64) -> io::Result<Keep> {
        let file = new_file(&path)?;
        let (to, rx) = sync_channel(WAITING);
        std::thread::Builder::new()
            .name("syslog file".into())
            .spawn(move || write(file, &rx, most))?;
        Ok(Keep {
            to,
            lost: Default::default(),
        })
    }

    pub fn put(&self, m: Arc<Message>) {
        if self.to.try_send(m).is_err() {
            self.lost.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

fn write(file: File, rx: &Receiver<Arc<Message>>, most: u64) {
    let (mut f, mut size) = (BufWriter::new(file), 0);
    while let Ok(first) = rx.recv() {
        for m in std::iter::once(first).chain(rx.try_iter()) {
            let line = line_of(&m);
            size += line.len() as u64 + 1;
            if size > most {
                let _ = writeln!(f, "-- this file has reached its limit --");
                let _ = f.flush();
                return;
            }
            if writeln!(f, "{line}").is_err() {
                return;
            }
        }
        // Whoever looks at the file sees what came.
        if f.flush().is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn message(text: &str) -> Arc<Message> {
        let t = UNIX_EPOCH + Duration::from_millis(1_798_675_200_007);
        let from = [192, 0, 2, 1].into();
        Arc::new(Message::new(1, t, from, text.as_bytes(), false))
    }

    #[test]
    fn times() {
        for (s, want) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_399, "2000-02-28T23:59:59.000Z"),
            (951_782_400, "2000-02-29T00:00:00.000Z"),
            (1_798_675_200, "2026-12-31T00:00:00.000Z"),
            (4_107_542_400, "2100-03-01T00:00:00.000Z"),
        ] {
            assert_eq!(utc(UNIX_EPOCH + Duration::from_secs(s)), want);
        }
    }

    #[test]
    fn a_message_is_one_line_and_no_formula() {
        let bad = [
            message("<11>=HYPERLINK(\"http://x\")\r\n2026 fake line"),
            message("<11>Oct 11 22:14:15 h @cmd: x,\"y\""),
        ];
        let read = |csv: bool| {
            let mut out = Vec::new();
            write_all(&mut out, csv, &bad).expect("write");
            String::from_utf8(out).expect("text")
        };
        let text = read(false);
        assert_eq!(text.lines().count(), 2);
        assert!(text.starts_with("2026-12-31T00:00:00.007Z 192.0.2.1 err =HYPERLINK"));
        let csv = read(true);
        let lines: Vec<_> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(
            lines[1].contains(",\"'=HYPERLINK(\"\"http://x\"\")"),
            "{csv}"
        );
        assert!(
            lines[2].ends_with(",\"h\",\"'@cmd\",\"x,\"\"y\"\"\""),
            "{csv}"
        );
    }

    #[test]
    fn the_file_beside_has_an_end() {
        let dir = tempfile::tempdir().expect("folder");
        let p = dir.path().join("a.log");
        let k = Keep::open_with(p.clone(), 1000).expect("open");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&p).expect("file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for _ in 0..100 {
            k.put(message("<11>0123456789"));
        }
        let end = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let text = std::fs::read_to_string(&p).expect("read");
            if text.contains("limit") {
                assert!(text.len() < 1100);
                break;
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(Keep::open(p).is_err(), "never over a file that is there");
    }
}
