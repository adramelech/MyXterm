//! Port knocking (SSH-114): the row of ports a session knocks on before it connects. It is no secret: it goes over the
//! network in clear, and stands here as text. The engine that sends it is in `myxterm-ssh`.

use serde::{Deserialize, Serialize};

/// Most ports of one row.
pub const MAX_KNOCKS: usize = 16;
pub const PAUSE_MS: std::ops::RangeInclusive<u32> = 50..=5_000;
pub const DEFAULT_PAUSE_MS: u32 = 200;
pub const MAX_WAIT_MS: u32 = 10_000;
pub const DEFAULT_WAIT_MS: u32 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpKind {
    Ipv4,
    Ipv6,
}

/// Its `Debug` text has no ports: they stay out of logs and crash reports.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnockRow {
    /// `7000 8000/udp 9000`: TCP without a word.
    pub ports: String,
    /// Between two knocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_ms: Option<u32>,
    /// Between the last knock and the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u32>,
    /// Only addresses of this kind are knocked on and connected to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<IpKind>,
}

impl std::fmt::Debug for KnockRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KnockRow({})", self.ports.split_whitespace().count())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnockProblem {
    Empty,
    TooMany,
    /// Not `7000`, `7000/tcp` or `7000/udp`, or not 1 to 65535.
    Port(String),
    Pause,
    Wait,
}

/// `(port, is it UDP)` for each knock in `text`, which has spaces or commas between them.
pub fn parse_ports(text: &str) -> Result<Vec<(u16, bool)>, KnockProblem> {
    let mut row = Vec::new();
    for word in text
        .split([' ', ',', '\t'])
        .filter(|w| !w.is_empty())
        .take(MAX_KNOCKS + 1)
    {
        let bad = || KnockProblem::Port(word.chars().take(20).collect());
        let (port, kind) = word.split_once('/').unwrap_or((word, "tcp"));
        let udp = match kind.to_ascii_lowercase().as_str() {
            "tcp" => false,
            "udp" => true,
            _ => return Err(bad()),
        };
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        match port.parse::<u16>() {
            Ok(p) if p != 0 => row.push((p, udp)),
            _ => return Err(bad()),
        }
    }
    match row.len() {
        0 => Err(KnockProblem::Empty),
        n if n > MAX_KNOCKS => Err(KnockProblem::TooMany),
        _ => Ok(row),
    }
}

impl KnockRow {
    /// The row somebody typed, in the one form it is stored in.
    pub fn typed(
        text: &str,
        pause_ms: Option<u32>,
        wait_ms: Option<u32>,
        only: Option<IpKind>,
    ) -> Result<KnockRow, KnockProblem> {
        let row = KnockRow {
            ports: text.to_owned(),
            pause_ms: pause_ms.filter(|p| *p != DEFAULT_PAUSE_MS),
            wait_ms: wait_ms.filter(|w| *w != DEFAULT_WAIT_MS),
            only,
        };
        let ports = row.checked()?;
        Ok(KnockRow {
            ports: show(&ports),
            ..row
        })
    }

    /// Its ports, when everything in it can be used: the file may be somebody else's.
    pub fn checked(&self) -> Result<Vec<(u16, bool)>, KnockProblem> {
        if !PAUSE_MS.contains(&self.pause()) {
            return Err(KnockProblem::Pause);
        }
        if self.wait() > MAX_WAIT_MS {
            return Err(KnockProblem::Wait);
        }
        parse_ports(&self.ports)
    }

    pub fn pause(&self) -> u32 {
        self.pause_ms.unwrap_or(DEFAULT_PAUSE_MS)
    }

    pub fn wait(&self) -> u32 {
        self.wait_ms.unwrap_or(DEFAULT_WAIT_MS)
    }

    /// What somebody agrees to: the whole row with its times, for session `id` and where it leads.
    pub fn consent_key(&self, id: &str, host: &str, port: u16) -> String {
        let only = match self.only {
            None => "any",
            Some(IpKind::Ipv4) => "ipv4",
            Some(IpKind::Ipv6) => "ipv6",
        };
        let host = host.trim().to_lowercase();
        let ports = parse_ports(&self.ports).map_or_else(|_| self.ports.clone(), |p| show(&p));
        let (pause, wait) = (self.pause(), self.wait());
        format!("{id}|{host}|{port}|{ports}|{pause}|{wait}|{only}")
    }
}

fn show(ports: &[(u16, bool)]) -> String {
    let one = |&(p, udp): &(u16, bool)| {
        if udp {
            format!("{p}/udp")
        } else {
            p.to_string()
        }
    };
    ports.iter().map(one).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_read_and_kept_in_one_form() {
        let row = KnockRow::typed(" 7000, 8000/UDP  9000/tcp ", Some(200), Some(1000), None);
        let row = row.expect("row");
        assert_eq!(row.ports, "7000 8000/udp 9000");
        assert_eq!((row.pause_ms, row.wait_ms), (None, Some(1000)));
        assert_eq!(row.checked().expect("ports")[1], (8000, true));
        let text = toml::to_string(&row).expect("write");
        assert_eq!(toml::from_str::<KnockRow>(&text).expect("read"), row);
        assert_eq!(format!("{row:?}"), "KnockRow(3)", "no ports in a log");
    }

    #[test]
    fn what_is_no_row_is_refused() {
        let typed = |t: &str| KnockRow::typed(t, None, None, None).expect_err("refused");
        assert_eq!(typed(" , "), KnockProblem::Empty);
        assert_eq!(typed(&"1 ".repeat(17)), KnockProblem::TooMany);
        for bad in ["0", "65536", "+80", "80/sctp", "80/", "ssh", "80:udp"] {
            assert_eq!(typed(bad), KnockProblem::Port(bad.into()));
        }
        let times = |p, w| KnockRow::typed("1", Some(p), Some(w), None).expect_err("refused");
        assert_eq!(times(49, 0), KnockProblem::Pause);
        assert_eq!(times(50, 10_001), KnockProblem::Wait);
    }

    #[test]
    fn the_agreement_is_for_this_row_at_this_host_only() {
        let row = |p: &str, only| KnockRow::typed(p, None, None, only).expect("row");
        let key = |r: &KnockRow, h: &str, p| r.consent_key("s-1", h, p);
        let a = row("1 2", None);
        assert_eq!(
            key(&a, "Host.example ", 22),
            key(&row("1,2/tcp", None), "host.example", 22)
        );
        for other in [
            key(&a, "other.example", 22),
            key(&a, "host.example", 23),
            key(&row("2 1", None), "host.example", 22),
            key(&row("1 2/udp", None), "host.example", 22),
            key(&row("1 2", Some(IpKind::Ipv4)), "host.example", 22),
            a.consent_key("s-2", "host.example", 22),
        ] {
            assert_ne!(key(&a, "host.example", 22), other);
        }
    }
}
