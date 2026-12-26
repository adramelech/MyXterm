//! This computer's listening ports and connections with the program behind each (TOOL-103).
//!
//! macOS: `lsof` with its field output. Windows: `netstat -ano` and `tasklist`; both print words in the system's
//! language, so nothing here depends on a word. Linux: `/proc`, read directly, because `ss` and `netstat` may be
//! missing. Nothing needs administrator rights; without them some programs stay unnamed (macOS leaves them out).

use crate::ping::Invocation;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Most sockets one run reports.
pub const MAX_SOCKETS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub const fn name(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

/// One listening port, or one connection when `remote` is there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Socket {
    pub port: u16,
    pub proto: Proto,
    /// `0.0.0.0` or `::`: every address of this computer.
    pub addr: IpAddr,
    pub remote: Option<(IpAddr, u16)>,
    pub pid: Option<u32>,
    pub program: Option<String>,
}

impl Socket {
    /// Whether `filter` names this socket: a number is a port (either end) or a process id, anything else a part of
    /// the program's name.
    pub fn matches(&self, filter: &str) -> bool {
        if filter.is_empty() {
            return true;
        }
        if let Ok(n) = filter.parse::<u32>() {
            return u32::from(self.port) == n
                || self.pid == Some(n)
                || self.remote.is_some_and(|(_, p)| u32::from(p) == n);
        }
        (self.program.as_deref()).is_some_and(|p| p.to_lowercase().contains(&filter.to_lowercase()))
    }
}

/// Listening ports first, by number; the same line twice (a program and its workers share a socket) once.
pub(crate) fn tidy(mut found: Vec<Socket>, filter: &str) -> (Vec<Socket>, bool) {
    found.retain(|s| s.matches(filter));
    found.sort_by_cached_key(|s| (s.remote.is_some(), s.clone()));
    found.dedup();
    let cut = found.len() > MAX_SOCKETS;
    found.truncate(MAX_SOCKETS);
    (found, cut)
}

/// `1.2.3.4:80`, `[::1]:80`, `[fe80::1%en0]:80`, `*:80` (`any` is what `*` stands for). No port (`*:*`): `None`.
fn endpoint(s: &str, any: IpAddr) -> Option<(IpAddr, u16)> {
    let (host, port) = s.rsplit_once(':')?;
    let port = port.parse().ok()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.split_once('%').map_or(host, |(h, _)| h);
    let addr = if host == "*" { any } else { host.parse().ok()? };
    Some((addr, port))
}

// ---- macOS ----

pub(crate) fn lsof(connections: bool) -> Invocation {
    let mut args = vec!["-nP", "-iTCP", "-iUDP"];
    if !connections {
        args.push("-sTCP:LISTEN");
    }
    args.push("-FpctPnT");
    Invocation {
        program: crate::find_program(&["/usr/sbin/lsof"], "lsof"),
        args: args.into_iter().map(String::from).collect(),
        c_locale: true,
    }
}

/// Reads `lsof -F`: one field per line, a process's before its sockets'.
#[derive(Default)]
pub(crate) struct Lsof {
    pid: Option<u32>,
    program: Option<String>,
    v6: bool,
    proto: Option<Proto>,
    name: Option<String>,
    listens: bool,
    pub found: Vec<Socket>,
}

impl Lsof {
    pub fn line(&mut self, l: &str) {
        let Some(field) = l.chars().next() else {
            return;
        };
        let value = &l[field.len_utf8()..];
        match field {
            'p' => {
                self.end_socket();
                self.pid = value.parse().ok();
                self.program = None;
            }
            'c' => self.program = Some(value.to_string()),
            'f' => self.end_socket(),
            't' => self.v6 = value == "IPv6",
            'P' => {
                self.proto = match value {
                    "TCP" => Some(Proto::Tcp),
                    "UDP" => Some(Proto::Udp),
                    _ => None,
                }
            }
            'n' => self.name = Some(value.to_string()),
            'T' if value == "ST=LISTEN" => self.listens = true,
            _ => {}
        }
    }

    /// The fields of one socket are complete. Also to be called at the end of the output.
    pub fn end_socket(&mut self) {
        let (name, proto) = (self.name.take(), self.proto.take());
        let listens = std::mem::take(&mut self.listens);
        let (Some(name), Some(proto)) = (name, proto) else {
            return;
        };
        let any = if self.v6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let (local, remote) = match name.split_once("->") {
            Some((l, r)) => (l, endpoint(r, any)),
            None => (&*name, None),
        };
        // A TCP socket that neither listens nor is connected (closed, or bound only) holds no port for others.
        if proto == Proto::Tcp && !listens && remote.is_none() {
            return;
        }
        if let Some((addr, port)) = endpoint(local, any) {
            self.found.push(Socket {
                port,
                proto,
                addr,
                remote,
                pid: self.pid,
                program: self.program.clone(),
            });
        }
    }
}

// ---- Windows ----

pub(crate) fn netstat() -> Invocation {
    Invocation {
        program: crate::system32("netstat.exe"),
        args: vec!["-ano".into()],
        c_locale: false,
    }
}

pub(crate) fn tasklist() -> Invocation {
    Invocation {
        program: crate::system32("tasklist.exe"),
        args: ["/fo", "csv", "/nh"].map(String::from).to_vec(),
        c_locale: false,
    }
}

/// One line of `netstat -ano`. A listening TCP socket has the peer `0.0.0.0:0`; its state is a translated word.
pub(crate) fn netstat_line(l: &str) -> Option<Socket> {
    let words: Vec<&str> = l.split_whitespace().collect();
    let (&proto, &local, &remote, &pid) =
        (words.first()?, words.get(1)?, words.get(2)?, words.last()?);
    let proto = match proto {
        "TCP" => Proto::Tcp,
        "UDP" => Proto::Udp,
        _ => return None,
    };
    let (addr, port) = endpoint(local, IpAddr::V4(Ipv4Addr::UNSPECIFIED))?;
    let remote = endpoint(remote, addr).filter(|&(_, port)| port != 0);
    Some(Socket {
        port,
        proto,
        addr,
        remote,
        // Connections that ended belong to process 0.
        pid: pid.parse().ok().filter(|&p| p != 0),
        program: None,
    })
}

/// One line of `tasklist /fo csv /nh`: `"name.exe","1234",…`.
pub(crate) fn tasklist_line(l: &str) -> Option<(u32, String)> {
    let mut fields = l.trim().trim_start_matches('"').split("\",\"");
    let name = fields.next()?;
    let pid = fields.next()?.parse().ok()?;
    Some((pid, name.to_string()))
}

// ---- Linux ----

/// The files of `/proc/net` with the sockets, and what they hold.
pub(crate) const PROC_NET: [(&str, Proto); 4] = [
    ("/proc/net/tcp", Proto::Tcp),
    ("/proc/net/tcp6", Proto::Tcp),
    ("/proc/net/udp", Proto::Udp),
    ("/proc/net/udp6", Proto::Udp),
];

/// `0100007F:1F90`: the address as the kernel's native 32-bit words, the port as a number.
fn proc_endpoint(s: &str) -> Option<(IpAddr, u16)> {
    let (addr, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let word = |i: usize| {
        let hex = addr.get(i * 8..i * 8 + 8)?;
        Some(u32::from_str_radix(hex, 16).ok()?.to_ne_bytes())
    };
    let addr = match addr.len() {
        8 => IpAddr::from(word(0)?),
        32 => {
            let mut all = [0u8; 16];
            for (i, four) in all.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *four = word(i)?;
            }
            let v6 = Ipv6Addr::from(all);
            v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4)
        }
        _ => return None,
    };
    Some((addr, port))
}

/// One line of `/proc/net/{tcp,udp}{,6}`, with the socket's inode.
pub(crate) fn proc_line(proto: Proto, l: &str) -> Option<(u64, Socket)> {
    let words: Vec<&str> = l.split_whitespace().collect();
    let (addr, port) = proc_endpoint(words.get(1)?)?;
    let remote = proc_endpoint(words.get(2)?).filter(|&(_, port)| port != 0);
    const LISTEN: &str = "0A";
    if proto == Proto::Tcp && remote.is_none() && words.get(3) != Some(&LISTEN) {
        return None;
    }
    let inode = words.get(9)?.parse().ok()?;
    Some((
        inode,
        Socket {
            port,
            proto,
            addr,
            remote,
            pid: None,
            program: None,
        },
    ))
}

/// Who holds each of `inodes`, as far as this user may look. `go_on` is asked before each process.
pub(crate) fn owners(
    proc: &std::path::Path,
    go_on: &dyn Fn() -> bool,
) -> HashMap<u64, (u32, String)> {
    let mut out = HashMap::new();
    for entry in std::fs::read_dir(proc).into_iter().flatten().flatten() {
        if !go_on() {
            break;
        }
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let mut name = None;
        for fd in (std::fs::read_dir(entry.path().join("fd"))
            .into_iter()
            .flatten())
        .flatten()
        {
            let Some(inode) = std::fs::read_link(fd.path()).ok().and_then(|to| {
                let to = to.to_str()?;
                to.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
            }) else {
                continue;
            };
            let name = name.get_or_insert_with(|| {
                let comm = std::fs::read(entry.path().join("comm")).unwrap_or_default();
                String::from_utf8_lossy(&comm).trim_end().to_string()
            });
            out.entry(inode).or_insert_with(|| (pid, name.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn short(s: &Socket) -> String {
        let remote = (s.remote).map_or(String::new(), |(a, p)| format!(" -> {a} {p}"));
        format!(
            "{} {} {}{remote} {:?} {}",
            s.proto.name(),
            s.addr,
            s.port,
            s.pid,
            s.program.as_deref().unwrap_or("?")
        )
    }

    #[test]
    fn lsof_fields_make_sockets() {
        let mut p = Lsof::default();
        let out = "p501\ncssh\nf3\ntIPv4\nPTCP\nn192.0.2.7:52120->192.0.2.22:22\nTST=ESTABLISHED\nTQR=0\n\
                   f4\ntIPv6\nPTCP\nn[::1]:9100\nTST=LISTEN\nf5\ntIPv4\nPTCP\nn*:7000\nTST=CLOSED\n\
                   p777\ncControl Center\nf9\ntIPv4\nPTCP\nn*:5000\nTST=LISTEN\nf10\ntIPv6\nPTCP\nn*:5000\nTST=LISTEN\n\
                   p900\ncmdns\nf6\ntIPv4\nPUDP\nn*:5353\nf7\ntIPv4\nPUDP\nn*:*\n\
                   f8\ntIPv6\nPUDP\nn[fe80:4::1%en0]:123";
        for l in out.lines() {
            p.line(l);
        }
        p.end_socket();
        assert_eq!(
            p.found.iter().map(short).collect::<Vec<_>>(),
            [
                "tcp 192.0.2.7 52120 -> 192.0.2.22 22 Some(501) ssh",
                "tcp ::1 9100 Some(501) ssh",
                "tcp 0.0.0.0 5000 Some(777) Control Center",
                "tcp :: 5000 Some(777) Control Center",
                "udp 0.0.0.0 5353 Some(900) mdns",
                "udp fe80:4::1 123 Some(900) mdns",
            ]
        );
    }

    #[test]
    fn netstat_is_read_in_any_language() {
        let out = "\r\nAktive Verbindungen\r\n\r\n  Proto  Lokale Adresse  Remoteadresse  Status  PID\r\n\
                   \x20 TCP    0.0.0.0:135    0.0.0.0:0        ABH\u{fffd}REN    1048\r\n\
                   \x20 TCP    192.0.2.5:50001  192.0.2.9:443  HERGESTELLT    4312\r\n\
                   \x20 TCP    192.0.2.5:50002  192.0.2.9:443  WARTEND    0\r\n\
                   \x20 TCP    [::]:135       [::]:0           ABH\u{fffd}REN    1048\r\n\
                   \x20 UDP    [fe80::1%12]:1900  *:*              5678\r\n";
        let found: Vec<_> = out.lines().filter_map(netstat_line).collect();
        assert_eq!(
            found.iter().map(short).collect::<Vec<_>>(),
            [
                "tcp 0.0.0.0 135 Some(1048) ?",
                "tcp 192.0.2.5 50001 -> 192.0.2.9 443 Some(4312) ?",
                "tcp 192.0.2.5 50002 -> 192.0.2.9 443 None ?",
                "tcp :: 135 Some(1048) ?",
                "udp fe80::1 1900 Some(5678) ?",
            ]
        );
        assert_eq!(
            tasklist_line("\"svchost.exe\",\"1048\",\"Services\",\"0\",\"9.876 K\"\r"),
            Some((1048, "svchost.exe".into()))
        );
        assert_eq!(tasklist_line("INFO: none"), None);
    }

    #[test]
    fn proc_net_is_read() {
        let word = |b: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(b));
        let v4 = |b, port: u16| format!("{}:{port:04X}", word(b));
        let v6 = |b: [u8; 16], port: u16| {
            let words: String = (0..4)
                .map(|i| word(b[i * 4..i * 4 + 4].try_into().expect("four")))
                .collect();
            format!("{words}:{port:04X}")
        };
        let line = |l: &str, r: &str, st: &str| {
            format!(
                "   0: {l} {r} {st} 00000000:00000000 00:00000000 00000000  1000  0 4242 1 0 100"
            )
        };
        let zero = v4([0; 4], 0);
        let ask = |proto, l: String| proc_line(proto, &l).map(|(inode, s)| (inode, short(&s)));
        let own = v4([127, 0, 0, 1], 8080);
        assert_eq!(
            ask(Proto::Tcp, line(&own, &zero, "0A")),
            Some((4242, "tcp 127.0.0.1 8080 None ?".into()))
        );
        assert_eq!(ask(Proto::Tcp, line(&own, &zero, "07")), None, "closed");
        let (l, r) = (v6(Ipv6Addr::LOCALHOST.octets(), 22), "2001:db8::9");
        let r = v6(r.parse::<Ipv6Addr>().expect("v6").octets(), 50000);
        assert_eq!(
            ask(Proto::Tcp, line(&l, &r, "01")).expect("one").1,
            "tcp ::1 22 -> 2001:db8::9 50000 None ?"
        );
        let mapped = v6(Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped().octets(), 53);
        let none = v6([0; 16], 0);
        assert_eq!(
            ask(Proto::Udp, line(&mapped, &none, "07")).expect("one").1,
            "udp 192.0.2.1 53 None ?"
        );
        let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";
        assert!(proc_line(Proto::Tcp, head).is_none());
    }

    #[test]
    fn a_filter_is_a_port_a_process_or_a_name() {
        let s = |port, program: &str, remote| Socket {
            port,
            proto: Proto::Tcp,
            addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
            remote,
            pid: Some(80),
            program: Some(program.into()),
        };
        let to = Some((IpAddr::V4(Ipv4Addr::LOCALHOST), 443));
        let all = vec![
            s(9000, "curl", to),
            s(8080, "Java", None),
            s(8080, "Java", None),
        ];
        let ports = |f: &str| {
            let (found, cut) = tidy(all.clone(), f);
            assert!(!cut);
            found.iter().map(|s| s.port).collect::<Vec<_>>()
        };
        assert_eq!(ports(""), [8080, 9000], "listening first, each once");
        assert_eq!(ports("443"), [9000]);
        assert_eq!(ports("java"), [8080]);
        assert_eq!(ports("80"), [8080, 9000], "the process id");
        assert!(ports("808").is_empty(), "not a part of a number");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_owner_of_a_socket_is_found() {
        let _l = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
        let found = owners(std::path::Path::new("/proc"), &|| true);
        assert!(found.values().any(|(pid, _)| *pid == std::process::id()));
    }
}
