//! What `/proc` and `df` print, parsed. Every byte comes from the remote host: nothing here panics, every list has a
//! cap, sums saturate, and a line that doesn't fit is left out. Names are cleaned for the screen by [`clean`].

/// CPUs, network interfaces, file systems and processes looked at in one answer.
pub const MAX_CPUS: usize = 1024;
pub const MAX_INTERFACES: usize = 256;
pub const MAX_MOUNTS: usize = 256;
pub const MAX_PROCESSES: usize = 8192;
/// Characters of a name shown.
pub const MAX_NAME: usize = 64;

/// A name from the host as it may be drawn: no control characters, no characters that turn the text around or are
/// invisible, at most [`MAX_NAME`] characters.
pub fn clean(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{AD}' | '\u{61C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
    };
    let mut out: String = (name.chars())
        .map(|c| if hidden(c) { '\u{FFFD}' } else { c })
        .take(MAX_NAME)
        .collect();
    if name.chars().nth(MAX_NAME).is_some() {
        out.push('\u{2026}');
    }
    out
}

/// CPU time since the host started, in ticks: of all CPUs together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cpu {
    pub total: u64,
    pub idle: u64,
    /// CPUs that are on.
    pub count: usize,
}

/// The `cpu` lines of `/proc/stat`.
pub fn cpu(text: &str) -> Option<Cpu> {
    let mut out = None;
    let mut count = 0;
    for line in text.lines() {
        let mut f = line.split_ascii_whitespace();
        match f.next() {
            Some("cpu") if out.is_none() => {
                // user nice system idle iowait irq softirq steal; guest time (after them) is already in user.
                let v: Vec<u64> = f.take(8).map_while(|n| n.parse().ok()).collect();
                if v.len() < 4 {
                    return None;
                }
                let iowait = v.get(4).copied().unwrap_or(0);
                out = Some(Cpu {
                    total: v.iter().fold(0, |a, b| a.saturating_add(*b)),
                    idle: v[3].saturating_add(iowait),
                    count: 0,
                });
            }
            Some(name) if name.starts_with("cpu") && count < MAX_CPUS => count += 1,
            _ => {}
        }
    }
    out.map(|c| Cpu {
        count: count.max(1),
        ..c
    })
}

impl Cpu {
    /// How busy the CPUs were between `before` and now, 0 to 1. `None`: no time passed, or the host restarted.
    pub fn busy_since(&self, before: &Cpu) -> Option<f32> {
        let total = self.total.checked_sub(before.total).filter(|t| *t > 0)?;
        // iowait may go back a little: then the idle time is taken as what it was.
        let idle = self.idle.saturating_sub(before.idle).min(total);
        Some((total - idle) as f32 / total as f32)
    }
}

/// Memory in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Memory {
    pub total: u64,
    /// What programs use: the total without what the kernel could give away at once.
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

/// `/proc/meminfo`.
pub fn memory(text: &str) -> Option<Memory> {
    let get = |key: &str| -> Option<u64> {
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
        let kib: u64 = line.split_ascii_whitespace().next()?.parse().ok()?;
        Some(kib.saturating_mul(1024))
    };
    let total = get("MemTotal").filter(|t| *t > 0)?;
    // Kernels before 3.14 have no MemAvailable.
    let free = get("MemAvailable").or_else(|| {
        let more = ["Buffers", "Cached", "SReclaimable"].map(|k| get(k).unwrap_or(0));
        Some(
            more.iter()
                .fold(get("MemFree")?, |a, b| a.saturating_add(*b)),
        )
    })?;
    let swap_total = get("SwapTotal").unwrap_or(0);
    Some(Memory {
        total,
        used: total.saturating_sub(free),
        swap_total,
        swap_used: swap_total.saturating_sub(get("SwapFree").unwrap_or(swap_total)),
    })
}

/// `/proc/loadavg`: the load of the last 1, 5 and 15 minutes.
pub fn load(text: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = (text.split_ascii_whitespace().take(3))
        .map_while(|n| n.parse().ok().filter(|v: &f32| v.is_finite() && *v >= 0.0))
        .collect();
    v.try_into().ok()
}

/// `/proc/uptime`: whole seconds since the host started.
pub fn uptime(text: &str) -> Option<u64> {
    text.split_ascii_whitespace()
        .next()?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// One network interface's counters since it came up, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub received: u64,
    pub sent: u64,
}

/// `/proc/net/dev` without the loopback.
pub fn interfaces(text: &str) -> Vec<Interface> {
    text.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let v: Vec<u64> = (rest.split_ascii_whitespace().take(9))
                .map_while(|n| n.parse().ok())
                .collect();
            let name = name.trim();
            (v.len() == 9 && name != "lo").then(|| Interface {
                name: name.to_string(),
                received: v[0],
                sent: v[8],
            })
        })
        .take(MAX_INTERFACES)
        .collect()
}

/// An interface whose traffic also passes another one of the list: bridges, bonds, VLANs, tunnels, container ends.
fn stacked(name: &str) -> bool {
    const PREFIXES: [&str; 14] = [
        "veth", "docker", "br", "virbr", "vnet", "bond", "team", "tun", "tap", "wg", "cni",
        "flannel", "cali", "ifb",
    ];
    name.contains('.') || PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Bytes (received, sent) of all interfaces between two samples, each byte counted once. An interface that came,
/// went or started again at zero in between counts for nothing this time.
pub fn traffic(before: &[Interface], now: &[Interface]) -> (u64, u64) {
    let physical = now.iter().any(|i| !stacked(&i.name));
    now.iter()
        .filter(|i| !physical || !stacked(&i.name))
        .filter_map(|i| {
            let b = before.iter().find(|b| b.name == i.name)?;
            Some((
                i.received.checked_sub(b.received)?,
                i.sent.checked_sub(b.sent)?,
            ))
        })
        .fold((0, 0), |a, b| {
            (a.0.saturating_add(b.0), a.1.saturating_add(b.1))
        })
}

/// A mounted file system, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// The device or share.
    pub source: String,
    pub path: String,
    pub total: u64,
    pub used: u64,
    /// As `df` rounds it, reserved space counted as used.
    pub percent: u8,
}

/// `df -P -k`, without memory file systems and read-only images; the root first, then the fullest.
pub fn mounts(text: &str) -> Vec<Mount> {
    let mut out: Vec<Mount> = text
        .lines()
        .take(MAX_MOUNTS)
        .filter_map(|l| {
            // source, 1024-blocks, used, available, capacity, path; the source and the path may contain spaces.
            let words: Vec<&str> = l.split_ascii_whitespace().collect();
            let at = (4..words.len()).find(|&i| {
                words[i]
                    .strip_suffix('%')
                    .is_some_and(|p| p.parse::<u8>().is_ok())
                    && words[i - 3..i].iter().all(|w| w.parse::<u64>().is_ok())
            })?;
            let path = l.split_once(&format!(" {} ", words[at]))?.1.trim_start();
            let kib = |i: usize| words[i].parse::<u64>().map(|k| k.saturating_mul(1024));
            let source = words[..at - 3].join(" ");
            let hidden = [
                "tmpfs", "devtmpfs", "udev", "shm", "none", "run", "dev", "efivarfs",
            ];
            if hidden.contains(&source.as_str())
                || source.starts_with("/dev/loop")
                || !path.starts_with('/')
            {
                return None;
            }
            let (total, used) = (kib(at - 3).ok()?, kib(at - 2).ok()?);
            (total > 0).then(|| Mount {
                source,
                path: path.to_string(),
                total,
                used,
                percent: words[at]
                    .trim_end_matches('%')
                    .parse()
                    .unwrap_or(0)
                    .min(100),
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (b.path == "/", b.percent, &a.path).cmp(&(a.path == "/", a.percent, &b.path))
    });
    // The same disk mounted in many places is one line, and a container's layers lie on a disk that is listed.
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| {
        seen.insert(m.source.clone()) && (m.path == "/" || !m.source.starts_with("overlay"))
    });
    out
}

/// One process, from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    /// CPU time used so far, in ticks.
    pub ticks: u64,
    /// When it started, in ticks since the host did: with the pid it tells a process from a later one.
    pub started: u64,
    /// Memory in pages.
    pub pages: u64,
}

/// The `stat` files of many processes, one after another. A name may contain anything, a line break too: what doesn't
/// read as a whole line is left out.
pub fn processes(text: &str) -> Vec<Process> {
    text.lines()
        .filter_map(|l| {
            let (pid, rest) = l.split_once(" (")?;
            let (name, rest) = rest.rsplit_once(") ")?;
            let f: Vec<&str> = rest.split_ascii_whitespace().take(22).collect();
            // Field 3 of proc(5) is f[0].
            let num = |i: usize| f.get(i - 3)?.parse::<u64>().ok();
            Some(Process {
                pid: pid.parse().ok()?,
                name: name.to_string(),
                ticks: num(14)?.saturating_add(num(15)?),
                started: num(22)?,
                pages: num(24)?,
            })
        })
        .take(MAX_PROCESSES)
        .collect()
}

/// A process and the share of one CPU it used between two samples (1.0 = one CPU all the time).
#[derive(Debug, Clone, PartialEq)]
pub struct Busy {
    pub process: Process,
    pub cpu: f32,
}

/// The `n` busiest processes, by CPU, then by memory. `cpu` are the CPU figures of the same two moments, so no clock
/// rate is needed.
pub fn busiest(before: &[Process], now: Vec<Process>, cpu: (&Cpu, &Cpu), n: usize) -> Vec<Busy> {
    let old: std::collections::HashMap<(u32, u64), u64> = (before.iter())
        .map(|p| ((p.pid, p.started), p.ticks))
        .collect();
    let passed = cpu.1.total.saturating_sub(cpu.0.total) as f32 / cpu.1.count.max(1) as f32;
    let mut all: Vec<Busy> = now
        .into_iter()
        .map(|p| {
            let used = old
                .get(&(p.pid, p.started))
                .map_or(0, |t| p.ticks.saturating_sub(*t));
            Busy {
                cpu: if passed > 0.0 {
                    (used as f32 / passed).min(cpu.1.count as f32)
                } else {
                    0.0
                },
                process: p,
            }
        })
        .collect();
    all.sort_by(|a, b| {
        (b.cpu.total_cmp(&a.cpu))
            .then(b.process.pages.cmp(&a.process.pages))
            .then(a.process.pid.cmp(&b.process.pid))
    });
    all.truncate(n);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    // From a Rocky Linux 10 host.
    const STAT: &str = "cpu  72770 8122 51851 100682212 3465 30736 10638 1351 0 0\n\
        cpu0 33893 3829 24305 50347323 2139 14267 5209 655 0 0\ncpu1 38876 4293 27545 50334889 1326 16468 5429 696 0 0\n";
    const MEM: &str = "MemTotal:        2776428 kB\nMemFree:          637632 kB\nMemAvailable:    1730872 kB\n\
        Buffers:            3956 kB\nCached:          1294360 kB\nSwapCached:            0 kB\n\
        SwapTotal:       2097148 kB\nSwapFree:        2096124 kB\nSReclaimable:      63476 kB\n";
    const NET: &str = "Inter-|   Receive                                                |  Transmit\n \
        face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    \
        lo: 2757603   14440    0    0    0     0          0         0  2757603   14440    0    0    0     0       0          0\n  \
        eth0: 527737507  374324    0 16817    0     0          0         0 31908744  135695    0    0    0     0       0          0\n";
    const DF: &str = "Filesystem     1024-blocks    Used Available Capacity Mounted on\n\
        devtmpfs           1344812       0   1344812       0% /dev\n\
        tmpfs               555288    8304    546984       2% /run\n\
        /dev/vda3           958464  288960    669504      31% /boot\n\
        /dev/vda4         30262252 4356780  25905472      15% /\n\
        /dev/loop3           65536   65536         0     100% /snap/core/1\n\
        nas:/my files     10485760 9437184   1048576      90% /mnt/my files\n\
        overlay           30262252 4356780  25905472      15% /var/lib/docker/overlay2/x/merged\n";
    const PS: &str = "1 (systemd) S 0 1 1 0 -1 4194560 117222 4460076 242 2416 372 313 11807 2359 20 0 1 0 17 111992832 4277 18446744073709551615 1 1 0\n\
        1021 (a) b (c)) S 1 1021 1021 0 -1 4194560 376 0 11 0 7 3 0 0 20 0 1 0 601 11452416 1120 18446744073709551615 1 1 0\n";

    #[test]
    fn figures_of_a_real_host() {
        let c = cpu(STAT).expect("cpu");
        assert_eq!((c.count, c.idle), (2, 100682212 + 3465));
        assert_eq!(
            c.total,
            72770 + 8122 + 51851 + 100682212 + 3465 + 30736 + 10638 + 1351
        );
        let m = memory(MEM).expect("memory");
        assert_eq!(m.used, (2776428 - 1730872) * 1024);
        assert_eq!(m.swap_used, 1024 * 1024);
        assert_eq!(load("0.10 1.25 3.00 1/442 63366\n"), Some([0.1, 1.25, 3.0]));
        assert_eq!(uptime("504518.97 1006822.13\n"), Some(504518));
        let n = interfaces(NET);
        assert_eq!(n.len(), 1);
        assert_eq!(
            (n[0].name.as_str(), n[0].received, n[0].sent),
            ("eth0", 527737507, 31908744)
        );
        let paths: Vec<_> = mounts(DF)
            .into_iter()
            .map(|m| (m.path, m.percent))
            .collect();
        assert_eq!(
            paths,
            [
                ("/".into(), 15),
                ("/mnt/my files".to_string(), 90),
                ("/boot".into(), 31)
            ]
        );
        let p = processes(PS);
        assert_eq!(
            (p[0].pid, p[0].ticks, p[0].started, p[0].pages),
            (1, 685, 17, 4277)
        );
        assert_eq!((p[1].name.as_str(), p[1].ticks), ("a) b (c)", 10));
    }

    #[test]
    fn a_kernel_without_memavailable() {
        let old = MEM.replace("MemAvailable:    1730872 kB\n", "");
        let free = 637632 + 3956 + 1294360 + 63476;
        assert_eq!(memory(&old).expect("memory").used, (2776428 - free) * 1024);
    }

    #[test]
    fn rates_survive_a_restart_and_changing_interfaces() {
        let at = |total, idle| Cpu {
            total,
            idle,
            count: 4,
        };
        assert_eq!(at(200, 150).busy_since(&at(100, 75)), Some(0.25));
        assert_eq!(
            at(200, 70).busy_since(&at(100, 75)),
            Some(1.0),
            "iowait went back"
        );
        assert_eq!(at(100, 75).busy_since(&at(100, 75)), None);
        assert_eq!(at(10, 5).busy_since(&at(100, 75)), None, "restarted");
        let i = |name: &str, received, sent| Interface {
            name: name.into(),
            received,
            sent,
        };
        let before = [
            i("eth0", 100, 100),
            i("eth1", 900, 5),
            i("docker0", 0, 0),
            i("eth0.7", 0, 0),
        ];
        let now = [
            i("eth0", 150, 130),
            i("eth1", 10, 9),
            i("eth2", 7777, 7777),
            i("docker0", 50, 50),
            i("eth0.7", 40, 40),
        ];
        assert_eq!(traffic(&before, &now), (50, 30));
        // Only a tunnel is there: it is what the host has.
        assert_eq!(traffic(&[i("wg0", 1, 1)], &[i("wg0", 3, 4)]), (2, 3));
    }

    #[test]
    fn the_busiest_processes() {
        let p = |pid, started, ticks, pages| Process {
            pid,
            name: format!("p{pid}"),
            ticks,
            started,
            pages,
        };
        let cpus = |total| Cpu {
            total,
            idle: 0,
            count: 2,
        };
        // 200 ticks of two CPUs: 100 ticks passed.
        let got = busiest(
            &[p(1, 0, 10, 5), p(2, 0, 0, 1), p(3, 0, 90, 1)],
            vec![
                p(1, 0, 60, 5),
                p(2, 0, 150, 1),
                p(3, 77, 95, 9),
                p(4, 80, 0, 8),
            ],
            (&cpus(1000), &cpus(1200)),
            3,
        );
        let got: Vec<_> = got.iter().map(|b| (b.process.pid, b.cpu)).collect();
        // Pid 3 is another process now: what it used before is not known.
        assert_eq!(got, [(2, 1.5), (1, 0.5), (3, 0.0)]);
    }

    /// Hostile and cut text: any prefix, any byte changed. Nothing panics, nothing grows past its cap.
    #[test]
    fn broken_text_is_left_out() {
        let read = |t: &str| {
            let _ = (cpu(t), memory(t), load(t), uptime(t));
            assert!(interfaces(t).len() <= MAX_INTERFACES && mounts(t).len() <= MAX_MOUNTS);
            assert!(processes(t).len() <= MAX_PROCESSES);
        };
        for text in [STAT, MEM, NET, DF, PS] {
            for i in 0..text.len() {
                read(&text[..i]);
                for with in [
                    "\n",
                    "%",
                    ")",
                    " ",
                    "-",
                    "99999999999999999999999",
                    "\u{202E}",
                ] {
                    read(&format!("{}{with}{}", &text[..i], &text[i + 1..]));
                }
            }
        }
        let max = u64::MAX;
        read(&format!("cpu {max} {max} {max} {max} {max}\ncpu0\n"));
        read(&format!(
            "MemTotal: {max} kB\nMemFree: {max} kB\nBuffers: {max} kB\n"
        ));
        read(&format!("/dev/a {max} {max} {max} 255% /x\n"));
        assert_eq!(load("nan inf 1"), None);
        let many: String = (0..MAX_PROCESSES + 9)
            .map(|i| format!("{i} (x) S 0 1 1 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 5 0 1 0\n"))
            .collect();
        assert_eq!(processes(&many).len(), MAX_PROCESSES);
    }

    #[test]
    fn names_are_safe_to_draw() {
        assert_eq!(clean("ok \u{1b}[31m\u{202E}x"), "ok \u{FFFD}[31m\u{FFFD}x");
        assert_eq!(clean(&"\u{44f}".repeat(100)).chars().count(), MAX_NAME + 1);
        assert_eq!(clean("sshd"), "sshd");
    }
}
