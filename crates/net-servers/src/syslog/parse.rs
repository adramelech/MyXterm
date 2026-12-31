//! One syslog message, as far as it can be read (RFC 3164, RFC 5424, and what switches really send). Nothing here fails:
//! what isn't understood stays in the text.

use crate::unseen;
use std::net::IpAddr;
use std::ops::Range;
use std::time::SystemTime;

/// The longest message kept, in bytes; the rest is cut off.
pub const MAX_MESSAGE: usize = 8 << 10;

/// 0 is the worst.
pub const SEVERITIES: [&str; 8] = [
    "emerg", "alert", "crit", "err", "warning", "notice", "info", "debug",
];

pub const FACILITIES: [&str; 24] = [
    "kern", "user", "mail", "daemon", "auth", "syslog", "lpr", "news", "uucp", "cron", "authpriv",
    "ftp", "ntp", "audit", "alert", "clock", "local0", "local1", "local2", "local3", "local4",
    "local5", "local6", "local7",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Counts from 1 in the order they came.
    pub number: u64,
    /// This computer's clock.
    pub came: SystemTime,
    /// The packet says so. It is no proof.
    pub from: IpAddr,
    /// Of `<PRI>`: facility and severity.
    pub priority: Option<u8>,
    pub severity: Option<u8>,
    /// All of it after `<PRI>`, on one line, with nothing in it that acts on a terminal or changes the text around.
    line: Box<str>,
    host: Range<u16>,
    program: Range<u16>,
    text: Range<u16>,
    pub cut: bool,
}

impl Message {
    pub fn line(&self) -> &str {
        &self.line
    }

    fn part(&self, r: &Range<u16>) -> &str {
        self.line
            .get(usize::from(r.start)..usize::from(r.end))
            .unwrap_or("")
    }

    /// The name the sender gives itself; empty: none.
    pub fn host(&self) -> &str {
        self.part(&self.host)
    }

    pub fn program(&self) -> &str {
        self.part(&self.program)
    }

    /// What is left without the sender's time, host and program.
    pub fn text(&self) -> &str {
        self.part(&self.text)
    }

    pub fn facility(&self) -> Option<&'static str> {
        FACILITIES.get(usize::from(self.priority? >> 3)).copied()
    }

    /// Memory it takes, about.
    pub fn weight(&self) -> usize {
        self.line.len() + size_of::<Message>() + 32
    }

    pub fn new(number: u64, came: SystemTime, from: IpAddr, raw: &[u8], cut: bool) -> Message {
        let cut = cut || raw.len() > MAX_MESSAGE;
        let raw = &raw[..raw.len().min(MAX_MESSAGE)];
        let (priority, rest) = priority(raw);
        let line = clean(rest);
        let p = parts(&line);
        // `line` can be longer than `raw` by the marks for bad bytes: three bytes for one.
        let short = |r: Range<usize>| {
            let n = |i| u16::try_from(i).unwrap_or(u16::MAX);
            n(r.start)..n(r.end)
        };
        let severity = priority.map(|p| p & 7).or(p.severity);
        Message {
            number,
            came,
            from,
            priority,
            severity,
            host: short(p.host),
            program: short(p.program),
            text: short(p.text),
            line: line.into(),
            cut,
        }
    }
}

/// `<0>` to `<191>`.
fn priority(raw: &[u8]) -> (Option<u8>, &[u8]) {
    let end = raw.iter().take(5).position(|b| *b == b'>');
    let read = |end: usize| {
        let digits = raw.strip_prefix(b"<")?.get(..end - 1)?;
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let p: u8 = std::str::from_utf8(digits).ok()?.parse().ok()?;
        (p <= 191).then_some(p)
    };
    match end.filter(|e| *e > 0).and_then(|e| Some((read(e)?, e))) {
        Some((p, e)) => (Some(p), &raw[e + 1..]),
        None => (None, raw),
    }
}

/// One line without control characters, terminal escapes and direction marks.
fn clean(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let text = text.trim_end_matches(['\0', '\n', '\r', ' ']);
    // A mark that only says "this is UTF-8" (RFC 5424).
    text.chars()
        .filter(|c| *c != '\u{FEFF}')
        .map(|c| match c {
            '\t' => ' ',
            '\n' => '\u{21B5}',
            c if c.is_control() || unseen(c) => '\u{FFFD}',
            c => c,
        })
        .collect()
}

#[derive(Default)]
struct Parts {
    host: Range<usize>,
    program: Range<usize>,
    text: Range<usize>,
    severity: Option<u8>,
}

/// Where the next word starts and ends.
fn word(s: &str, at: usize) -> Range<usize> {
    let end = s[at..].find(' ').map_or(s.len(), |n| at + n);
    at..end
}

fn after(s: &str, at: usize) -> usize {
    at + s[at..].len() - s[at..].trim_start_matches(' ').len()
}

fn parts(s: &str) -> Parts {
    let all = Parts {
        text: 0..s.len(),
        ..Parts::default()
    };
    new_form(s)
        .or_else(|| cisco(s))
        .or_else(|| old_form(s))
        .unwrap_or(all)
}

/// RFC 5424: `1 TIME HOST PROGRAM PROCESS KIND [DATA] TEXT`, `-` for what isn't there.
fn new_form(s: &str) -> Option<Parts> {
    let mut at = s.strip_prefix("1 ").map(|_| 2)?;
    let mut words = [const { 0..0 }; 5];
    for w in &mut words {
        *w = word(s, at);
        at = w.end + 1;
        if w.start == w.end || at > s.len() {
            return None;
        }
    }
    let [time, host, program, ..] = words;
    let t = &s[time];
    if t != "-" && !(t.len() >= 10 && t.as_bytes()[4] == b'-' && t.contains('T')) {
        return None;
    }
    let mut end = at;
    if s[at..].starts_with('-') {
        end += 1;
    } else {
        // `[id a="b" c="d]"]`, one after the other. In quotes only `\` and `"` mean anything.
        while s[end..].starts_with('[') {
            let (mut quoted, mut escaped) = (false, false);
            let close = s[end..].char_indices().find(|(_, c)| {
                let last = *c == ']' && !quoted;
                if *c == '"' && !escaped {
                    quoted = !quoted;
                }
                escaped = *c == '\\' && !escaped;
                last
            })?;
            end += close.0 + 1;
        }
        if end == at {
            return None;
        }
    }
    // The data stays in the text: it can be all that a device says.
    let text = match s[at..end].starts_with('-') {
        true => after(s, end),
        false => at,
    };
    let some = |r: Range<usize>| if &s[r.clone()] == "-" { 0..0 } else { r };
    Some(Parts {
        host: some(host),
        program: some(program),
        text: text..s.len(),
        severity: None,
    })
}

/// `000123: *Mar  1 00:01:02.345: %LINK-3-UPDOWN: Interface Gi0/1, changed state to up`, on NX-OS and ASA alike:
/// whatever is before the `%` is numbers, names and times in many forms.
fn cisco(s: &str) -> Option<Parts> {
    for (start, _) in s.match_indices('%').take(4) {
        if start > 160 {
            return None;
        }
        let end = start + s[start..].find([':', ' '])?;
        if !s[end..].starts_with(':') {
            continue;
        }
        let mut pieces = s[start + 1..end].rsplitn(3, '-');
        let kind = pieces.next().unwrap_or("");
        let severity = pieces.next().and_then(|p| p.parse::<u8>().ok());
        let area = pieces.next().unwrap_or("");
        let plain = |t: &str| {
            let ok = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
            !t.is_empty() && t.bytes().all(ok)
        };
        if let Some(severity @ 0..=7) = severity
            && plain(kind)
            && plain(area)
        {
            return Some(Parts {
                host: 0..0,
                program: start..end,
                text: after(s, end + 1)..s.len(),
                severity: Some(severity),
            });
        }
    }
    None
}

/// `Mmm dd hh:mm:ss`, or an RFC 3339 time as rsyslog sends it. Gives where it ends.
fn time(s: &str) -> Option<usize> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let digits = |r: Range<usize>| {
        s.get(r)
            .is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
    };
    if s.get(..3).is_some_and(|m| MONTHS.contains(&m)) {
        let day = after(s, 3);
        let d = word(s, day);
        if d.len() > 2 || !digits(d.clone()) {
            return None;
        }
        let mut t = word(s, after(s, d.end));
        // Some write the year.
        if t.len() == 4 && digits(t.clone()) {
            t = word(s, after(s, t.end));
        }
        let clock = s[t.clone()].as_bytes();
        let ok = clock.len() >= 8 && clock[2] == b':' && clock[5] == b':';
        return ok.then_some(t.end);
    }
    let w = word(s, 0);
    let ok = digits(0..4) && s.as_bytes().get(4) == Some(&b'-') && s[w.clone()].contains('T');
    ok.then_some(w.end)
}

/// RFC 3164: `TIME HOST PROGRAM[12]: TEXT`. The host may be missing, and so may everything.
fn old_form(s: &str) -> Option<Parts> {
    let timed = time(s);
    let start = after(s, timed.unwrap_or(0));
    let tag = |at: usize| -> Option<(Range<usize>, usize)> {
        let w = word(s, at);
        let t = &s[w.clone()];
        let name = t.find(['[', ':']).unwrap_or(t.len());
        // "TEXT: more" without a time could be any sentence; a program's name is short and has no bracket first.
        let ends = t.ends_with(':');
        (ends && name > 0 && name <= 48).then(|| (at..at + name, after(s, w.end)))
    };
    if let Some((program, text)) = tag(start) {
        return Some(Parts {
            host: 0..0,
            program,
            text: text..s.len(),
            severity: None,
        });
    }
    timed?;
    let host = word(s, start);
    let rest = after(s, host.end);
    let (program, text) = tag(rest).unwrap_or((0..0, rest));
    Some(Parts {
        host,
        program,
        text: text..s.len(),
        severity: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &[u8]) -> Message {
        Message::new(1, SystemTime::UNIX_EPOCH, [192, 0, 2, 1].into(), raw, false)
    }

    /// What it must make of each: severity, host, program, text.
    #[test]
    fn what_devices_send() {
        for (raw, severity, host, program, text) in [
            // RFC 5424, its own examples.
            (
                "<34>1 2003-10-11T22:14:15.003Z mymachine.example.com su - ID47 - \u{FEFF}'su root' failed",
                Some(2),
                "mymachine.example.com",
                "su",
                "'su root' failed",
            ),
            (
                "<165>1 2003-10-11T22:14:15.003Z h evntslog - ID47 [a@1 x=\"3\" y=\"]\\\"]\"][b@2 z=\"h\"] An entry",
                Some(5),
                "h",
                "evntslog",
                "[a@1 x=\"3\" y=\"]\\\"]\"][b@2 z=\"h\"] An entry",
            ),
            ("<14>1 - - - - - -", Some(6), "", "", ""),
            // RFC 3164.
            (
                "<34>Oct 11 22:14:15 mymachine su: 'su root' failed for lonvick on /dev/pts/8",
                Some(2),
                "mymachine",
                "su",
                "'su root' failed for lonvick on /dev/pts/8",
            ),
            (
                "<86>Oct  1 02:14:15 web1 sshd[1201]: Accepted publickey",
                Some(6),
                "web1",
                "sshd",
                "Accepted publickey",
            ),
            (
                "<30>2026-12-31T10:00:00.123456+01:00 web1 systemd[1]: Started",
                Some(6),
                "web1",
                "systemd",
                "Started",
            ),
            // `logger` without a host.
            (
                "<13>Dec 31 10:00:00 root: hello",
                Some(5),
                "",
                "root",
                "hello",
            ),
            // Cisco IOS, IOS XE with a host name, NX-OS, ASA.
            (
                "<189>45: *Mar  1 00:46:01.123: %LINK-3-UPDOWN: Interface Gi0/1, changed state to up",
                Some(5),
                "",
                "%LINK-3-UPDOWN",
                "Interface Gi0/1, changed state to up",
            ),
            (
                "%SYS-SW2-5-CONFIG_I: Configured from console",
                Some(5),
                "",
                "%SYS-SW2-5-CONFIG_I",
                "Configured from console",
            ),
            (
                "<187>: 2026 Dec 31 10:00:00 UTC: %ETHPORT-3-IF_DOWN: down",
                Some(3),
                "",
                "%ETHPORT-3-IF_DOWN",
                "down",
            ),
            (
                "<166>Dec 31 2026 10:00:00: %ASA-6-302013: Built outbound TCP connection",
                Some(6),
                "",
                "%ASA-6-302013",
                "Built outbound TCP connection",
            ),
            // FortiGate and others: words with values, no head at all.
            (
                "<189>date=2026-12-31 time=10:00:00 devname=\"fw1\" level=\"notice\"",
                Some(5),
                "",
                "",
                "date=2026-12-31 time=10:00:00 devname=\"fw1\" level=\"notice\"",
            ),
            // Not syslog.
            ("GET / HTTP/1.1", None, "", "", "GET / HTTP/1.1"),
            ("100 % done", None, "", "", "100 % done"),
            ("<999>x", None, "", "", "<999>x"),
            ("<192>x", None, "", "", "<192>x"),
            ("<>x", None, "", "", "<>x"),
            ("", None, "", "", ""),
        ] {
            let m = read(raw.as_bytes());
            assert_eq!(
                (m.severity, m.host(), m.program(), m.text()),
                (severity, host, program, text),
                "{raw}"
            );
        }
        let m = read(b"<189>x");
        assert_eq!(m.facility(), Some("local7"));
    }

    /// A message can't act in a terminal it is pasted into, hide a part of itself or look like two.
    #[test]
    fn a_hostile_text_is_only_text() {
        let m = read(b"<13>a\x1b[2Jb\x07c\r\nd\xff\0\n");
        assert_eq!(m.line(), "a\u{FFFD}[2Jb\u{FFFD}c\u{FFFD}\u{21B5}d\u{FFFD}");
        let m = read("rm -rf \u{202E}txt.exe\u{200B}".as_bytes());
        assert!(m.line().chars().all(|c| !unseen(c)));
        let long = read(&[b'x'; 70_000]);
        assert!(long.cut);
        assert_eq!(long.line().len(), MAX_MESSAGE);
        // Three bytes for each bad one: longer than the message was, and still in the numbers.
        let bad = read(&[0xFF; 70_000]);
        assert_eq!(bad.text(), bad.line());
    }

    /// Any bytes give a message whose parts can be read.
    #[test]
    fn nothing_breaks_it() {
        let seeds: [&[u8]; 6] = [
            b"<34>1 2003-10-11T22:14:15.003Z h su - ID47 [a b=\"\\\"]\"] x",
            b"<189>45: *Mar  1 00:46:01.123: %LINK-3-UPDOWN: Interface",
            b"<34>Oct 11 22:14:15 mymachine su[1]: text",
            b"2026-12-31T10:00:00Z h p: t",
            "<1>1 \u{e4}\u{20ac}\u{1F600} - - - - \u{1F600}".as_bytes(),
            b"%A-1-B: %",
        ];
        let mut x = 9u32;
        let mut next = |n: usize| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as usize % n
        };
        for round in 0..60_000 {
            let mut raw = seeds[round % seeds.len()].to_vec();
            for _ in 0..next(4) + 1 {
                let i = next(raw.len());
                match next(4) {
                    0 => raw[i] = next(256) as u8,
                    1 => drop(raw.remove(i)),
                    2 => raw.insert(i, b" <>[]\"\\-:%1T"[next(12)]),
                    _ => raw.truncate(i + 1),
                }
                if raw.is_empty() {
                    raw.push(b' ');
                }
            }
            let m = read(&raw);
            let _ = (m.host(), m.program(), m.text(), m.facility());
        }
    }
}
