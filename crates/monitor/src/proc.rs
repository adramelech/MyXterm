//! What `/proc` and `df` print, parsed. Every byte comes from the remote host: nothing here panics, every list has a
//! cap, sums saturate, and a line that doesn't fit is left out. Names are cleaned for the screen by [`clean`].

use std::collections::{HashMap, HashSet};

/// Network interfaces and processes looked at in one answer.
pub const MAX_INTERFACES: usize = 4096;
pub const MAX_PROCESSES: usize = 8192;
/// File systems shown, and mounts read.
pub const MAX_MOUNTS: usize = 64;
pub const MAX_MOUNTED: usize = 4096;
/// Characters of a name shown, and of a path.
pub const MAX_NAME: usize = 64;
pub const MAX_PATH: usize = 256;

/// A name from the host as it may be drawn: no control characters, no characters that turn the text around or are
/// invisible, at most [`MAX_NAME`] characters. The parsers below return only cleaned names.
pub fn clean(name: &str) -> String {
    clean_to(name, MAX_NAME)
}

fn clean_to(name: &str, most: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{AD}' | '\u{61C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
    };
    let mut out: String = (name.chars())
        .map(|c| if hidden(c) { '\u{FFFD}' } else { c })
        .take(most)
        .collect();
    if name.chars().nth(most).is_some() {
        out.push('\u{2026}');
    }
    out
}

fn num(s: &str) -> Option<u64> {
    s.parse().ok()
}

/// CPU time of all CPUs together since the host started, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cpu {
    pub total: u64,
    pub idle: u64,
}

/// The first line of `/proc/stat`.
pub fn cpu(line: &str) -> Option<Cpu> {
    // user nice system idle iowait irq softirq steal; guest time (after them) is already in user and nice.
    let v: Vec<u64> = (line.strip_prefix("cpu ")?.split_ascii_whitespace().take(8))
        .map_while(num)
        .collect();
    (v.len() >= 4).then(|| Cpu {
        total: v.iter().fold(0, |a, b| a.saturating_add(*b)),
        idle: v[3].saturating_add(v.get(4).copied().unwrap_or(0)),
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
    /// `used` is worked out from older fields: this kernel (before 3.14) doesn't say what is available.
    pub estimate: bool,
}

/// `/proc/meminfo`.
pub fn memory(text: &str) -> Option<Memory> {
    let get = |key: &str| -> Option<u64> {
        let line = (text.lines()).find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
        Some(num(line.split_ascii_whitespace().next()?)?.saturating_mul(1024))
    };
    let or0 = |key: &str| get(key).unwrap_or(0);
    let total = get("MemTotal").filter(|t| *t > 0)?;
    let available = get("MemAvailable");
    let free = match available {
        Some(a) => a,
        // Shared memory is counted in Cached but can't be given away.
        None => (get("MemFree")?.saturating_add(or0("Buffers")))
            .saturating_add(or0("Cached"))
            .saturating_add(or0("SReclaimable"))
            .saturating_sub(or0("Shmem")),
    };
    let swap_total = or0("SwapTotal");
    Some(Memory {
        total,
        used: total.saturating_sub(free),
        swap_total,
        swap_used: swap_total.saturating_sub(get("SwapFree").unwrap_or(swap_total)),
        estimate: available.is_none(),
    })
}

/// `/proc/loadavg`: the load of the last 1, 5 and 15 minutes.
pub fn load(text: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = (text.split_ascii_whitespace().take(3))
        .map_while(|n| n.parse().ok().filter(|v: &f32| v.is_finite() && *v >= 0.0))
        .collect();
    v.try_into().ok()
}

/// `/proc/uptime`: hundredths of a second since the host started. Rates are worked out with this clock.
pub fn uptime(text: &str) -> Option<u64> {
    let (secs, rest) = text.split_ascii_whitespace().next()?.split_once('.')?;
    let hundredths = num(rest.get(..2)?)?;
    Some(num(secs)?.saturating_mul(100).saturating_add(hundredths))
}

/// One network interface's counters since it came up, in bytes; or what passed between two samples.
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
            // Old kernels print no space after the colon, and an alias has one in its name.
            let (name, rest) = l.rsplit_once(':')?;
            let v: Vec<u64> = (rest.split_ascii_whitespace().take(9))
                .map_while(num)
                .collect();
            let name = name.trim();
            (v.len() == 9 && !name.is_empty() && name != "lo").then(|| Interface {
                name: clean(name),
                received: v[0],
                sent: v[8],
            })
        })
        .take(MAX_INTERFACES)
        .collect()
}

/// `/proc/net/route`: the interfaces that hold a default route.
pub fn default_routes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_ascii_whitespace().take(8).collect();
        let default = f.len() == 8 && f[1] == "00000000" && f[7] == "00000000";
        let name = || clean(f[0]);
        if default && out.len() < 4 && !out.contains(&name()) {
            out.push(name());
        }
    }
    out
}

/// What went through the interfaces with a default route between two samples; without one (`/proc/net/route` is about
/// IPv4), through the one with the most traffic since the host started, so that it stays the same. Never a sum of all: a bridge, a bond or a VLAN counts the same bytes as the card under it. An interface
/// that is new, gone or whose counter went back has no figure this time.
pub fn traffic(before: &[Interface], now: &[Interface], routes: &[String]) -> Vec<Interface> {
    let sum = |i: &&Interface| i.received.saturating_add(i.sent);
    let mut which: Vec<&Interface> = (now.iter()).filter(|i| routes.contains(&i.name)).collect();
    if which.is_empty() {
        which.extend(now.iter().max_by_key(sum));
    }
    (which.into_iter())
        .filter_map(|i| {
            let b = before.iter().find(|b| b.name == i.name)?;
            Some(Interface {
                name: i.name.clone(),
                received: i.received.checked_sub(b.received)?,
                sent: i.sent.checked_sub(b.sent)?,
            })
        })
        .collect()
}

/// One line of `/proc/mounts`: where (as the host wrote it, never drawn), and which kind of file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    pub path: String,
    pub kind: String,
}

/// The second and third field of each line of `/proc/mounts`.
pub fn mounted(text: &str) -> Vec<Mounted> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (path, kind) = (f.next()?, f.next()?);
            // The kernel writes space, tab, line break and backslash as octal.
            let path = path
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\");
            Some(Mounted {
                path,
                kind: kind.to_string(),
            })
        })
        .take(MAX_MOUNTED)
        .collect()
}

/// A file system that another computer or a program serves: asking for its size can hang when that one is gone.
pub fn may_hang(m: &Mounted) -> bool {
    const KINDS: [&str; 16] = [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "ceph",
        "glusterfs",
        "9p",
        "afs",
        "lustre",
        "gfs2",
        "ocfs2",
        "beegfs",
        "davfs",
        "virtiofs",
        "fuse",
    ];
    KINDS.contains(&m.kind.as_str())
        // Every LXC container has lxcfs; the machine it runs on serves it.
        || (m.kind.starts_with("fuse.") && m.kind != "fuse.lxcfs")
        // systemd puts one at binfmt_misc on every host; nothing hangs there.
        || (m.kind == "autofs" && !m.path.starts_with("/proc/"))
}

/// A mounted file system, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// The device or share.
    pub source: String,
    pub path: String,
    pub total: u64,
    pub used: u64,
    /// Of what ordinary users may fill, as `df` counts.
    pub percent: u8,
}

/// A program's own read-only image, mounted while it runs: AppImage, or snap and squashfs through FUSE.
fn program_image(kind: &str) -> bool {
    kind.strip_prefix("fuse.")
        .is_some_and(|k| k.ends_with("AppImage") || k == "squashfuse" || k == "snapfuse")
}

/// `df -P -k`, without memory file systems and read-only images (always full); the root first, then the fullest.
pub fn mounts(text: &str, kinds: &[Mounted]) -> Vec<Mount> {
    const NOT_SHOWN: [&str; 8] = [
        "squashfs", "iso9660", "erofs", "tmpfs", "devtmpfs", "ramfs", "overlay", "efivarfs",
    ];
    // The last one mounted at a path is the one there.
    let kinds: HashMap<&str, &str> = (kinds.iter())
        .map(|m| (m.path.as_str(), m.kind.as_str()))
        .collect();
    let mut out: Vec<Mount> = text
        .lines()
        .take(MAX_MOUNTED)
        .filter_map(|l| {
            // source, 1024-blocks, used, available, capacity, path; the source and the path may contain spaces.
            let words: Vec<&str> = l.split_ascii_whitespace().collect();
            let at = (4..words.len()).find(|&i| {
                words[i].strip_suffix('%').is_some_and(|p| num(p).is_some())
                    && words[i - 3..i].iter().all(|w| num(w).is_some())
            })?;
            let path = l.split_once(&format!(" {} ", words[at]))?.1.trim_start();
            let kib = |i: usize| num(words[i]).map(|k| k.saturating_mul(1024));
            let (total, used, free) = (kib(at - 3)?, kib(at - 2)?, kib(at - 1)?);
            let whole = used.saturating_add(free);
            // In a container the root itself is an overlay.
            let kind = kinds.get(path)?;
            let shown = path == "/" || !(NOT_SHOWN.contains(kind) || program_image(kind));
            (shown && total > 0 && whole > 0).then(|| Mount {
                source: words[..at - 3].join(" "),
                path: path.to_string(),
                total,
                used,
                percent: (used as f64 * 100.0 / whole as f64).ceil().min(100.0) as u8,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (b.path == "/", b.percent, &a.path).cmp(&(a.path == "/", a.percent, &b.path))
    });
    // The same disk mounted in many places is one line.
    let mut seen = HashSet::new();
    out.retain(|m| seen.insert(m.source.clone()));
    out.truncate(MAX_MOUNTS);
    for m in &mut out {
        m.source = clean_to(&m.source, MAX_PATH);
        m.path = clean_to(&m.path, MAX_PATH);
    }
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
/// read as a whole line is left out, and the next line starts afresh.
pub fn processes(text: &str) -> Vec<Process> {
    text.lines()
        .filter_map(|l| {
            let (pid, rest) = l.split_once(" (")?;
            let (name, rest) = rest.rsplit_once(") ")?;
            let f: Vec<&str> = rest.split_ascii_whitespace().collect();
            // Field 3 of proc(5), the state, is f[0]; all after it are numbers.
            if f.len() < 22 || f[0].len() != 1 || f[1..].iter().any(|n| n.parse::<i128>().is_err())
            {
                return None;
            }
            let field = |i: usize| num(f[i - 3]);
            Some(Process {
                pid: pid.parse().ok()?,
                name: clean(name),
                ticks: field(14)?.saturating_add(field(15)?),
                started: field(22)?,
                pages: field(24)?,
            })
        })
        .take(MAX_PROCESSES)
        .collect()
}

/// A process and the share of one CPU it used between two samples (1.0 = one CPU all the time).
#[derive(Debug, Clone, PartialEq)]
pub struct Busy {
    pub process: Process,
    /// `None`: not there at the sample before.
    pub cpu: Option<f32>,
}

/// The `n` busiest processes, by CPU, then by memory. `passed`: the CPU time of all `cpus` together that passed
/// between the two samples, from the same answers, so no clock rate is needed. Without the number of CPUs no share is
/// known.
pub fn busiest(
    before: &[Process],
    now: Vec<Process>,
    passed: u64,
    cpus: Option<usize>,
    n: usize,
) -> Vec<Busy> {
    let old: HashMap<(u32, u64), u64> = (before.iter())
        .map(|p| ((p.pid, p.started), p.ticks))
        .collect();
    let cpus = cpus.unwrap_or(0) as f32;
    // Not a number, or endless, without them: then no share either.
    let one = Some(passed as f32 / cpus).filter(|t| t.is_finite() && *t > 0.0);
    let mut all: Vec<Busy> = now
        .into_iter()
        .map(|p| Busy {
            cpu: (old.get(&(p.pid, p.started)))
                .zip(one)
                .map(|(t, one)| (p.ticks.saturating_sub(*t) as f32 / one).min(cpus)),
            process: p,
        })
        .collect();
    all.sort_by(|a, b| {
        (b.cpu.unwrap_or(0.0).total_cmp(&a.cpu.unwrap_or(0.0)))
            .then(b.process.pages.cmp(&a.process.pages))
            .then(a.process.pid.cmp(&b.process.pid))
    });
    all.truncate(n);
    all
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // From a Rocky Linux 10 host (2 CPUs), two samples 10 s apart; the second one's figures are made up.
    pub const CPU: &str = "cpu  72770 8122 51851 100682212 3465 30736 10638 1351 0 0";
    const CPU2: &str = "cpu  73270 8122 51851 100683712 3465 30736 10638 1351 500 0";
    pub const MEM: &str = "MemTotal:        2776428 kB\nMemFree:          637632 kB\nMemAvailable:    1730872 kB\n\
        Buffers:            3956 kB\nCached:          1294360 kB\nSwapCached:            0 kB\n\
        SwapTotal:       2097148 kB\nSwapFree:        2096124 kB\nShmem:             36544 kB\nSReclaimable:      63476 kB\n";
    pub const NET: &str = "Inter-|   Receive                                                |  Transmit\n \
        face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    \
        lo: 2757603   14440    0    0    0     0          0         0  2757603   14440    0    0    0     0       0          0\n  \
        eth0:527737507  374324    0 16817    0     0          0         0 31908744  135695    0    0    0     0       0          0\n";
    pub const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
        eth0\t00000000\t010200C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
        docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
    const DF: &str = "Filesystem     1024-blocks    Used Available Capacity Mounted on\n\
        devtmpfs           1344812       0   1344812       0% /dev\n\
        tmpfs               555288    8304    546984       2% /run\n\
        /dev/vda3           958464  288960    669504      31% /boot\n\
        /dev/vda4         30262252 4356780  25905472      15% /\n\
        /dev/vda4         30262252 4356780  25905472      15% /srv/bind\n\
        /dev/loop3           65536   65536         0     100% /snap/core/1\n\
        client.AppImage      37888   37888         0     100% /tmp/.mount_clientIODFIb\n\
        snapfuse             65536   65536         0     100% /snap/lxd/2\n\
        nas:/my files     10485760 9437184   1048576      90% /mnt/my files\n\
        overlay           30262252 4356780  25905472      15% /var/lib/docker/overlay2/x/merged\n";
    pub const MOUNTS: &str = "/ xfs\n/dev devtmpfs\n/run tmpfs\n/proc/sys/fs/binfmt_misc autofs\n/boot xfs\n\
        /srv/bind xfs\n/snap/core/1 squashfs\n/tmp/.mount_clientIODFIb fuse.client.AppImage\n/snap/lxd/2 fuse.snapfuse\n/var/lib/lxcfs fuse.lxcfs\n/mnt/my\\040files nfs4\n\
        /var/lib/docker/overlay2/x/merged overlay\n";
    pub const PS: &str = "1 (systemd) S 0 1 1 0 -1 4194560 117222 4460076 242 2416 372 313 11807 2359 20 0 1 0 17 111992832 4277 18446744073709551615 1 1 0\n\
        1021 (a) b (c)) S 1 1021 1021 0 -1 4194560 376 0 11 0 7 3 0 0 20 0 1 0 601 11452416 1120 18446744073709551615 1 1 0\n";

    #[test]
    fn figures_of_a_real_host() {
        let c = cpu(CPU).expect("cpu");
        assert_eq!(c.idle, 100682212 + 3465);
        assert_eq!(
            c.total,
            72770 + 8122 + 51851 + 100682212 + 3465 + 30736 + 10638 + 1351
        );
        // 500 ticks of guest time are in user already: 500 of 2000 ticks were busy.
        assert_eq!(cpu(CPU2).expect("cpu").busy_since(&c), Some(0.25));
        let m = memory(MEM).expect("memory");
        assert_eq!((m.used, m.estimate), ((2776428 - 1730872) * 1024, false));
        assert_eq!(m.swap_used, 1024 * 1024);
        assert_eq!(load("0.10 1.25 3.00 1/442 63366\n"), Some([0.1, 1.25, 3.0]));
        assert_eq!(uptime("504518.97 1006822.13\n"), Some(50451897));
        let n = interfaces(NET);
        assert_eq!(n.len(), 1);
        assert_eq!(
            (n[0].name.as_str(), n[0].received, n[0].sent),
            ("eth0", 527737507, 31908744)
        );
        assert_eq!(default_routes(ROUTE), ["eth0"]);
        let p = processes(PS);
        assert_eq!(
            (p[0].pid, p[0].ticks, p[0].started, p[0].pages),
            (1, 685, 17, 4277)
        );
        assert_eq!((p[1].name.as_str(), p[1].ticks), ("a) b (c)", 10));
    }

    #[test]
    fn disks_without_images_memory_and_doubles() {
        let kinds = mounted(MOUNTS);
        let paths: Vec<_> = (mounts(DF, &kinds).into_iter())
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
        // The share, and the images: a program serves them. Not binfmt_misc.
        let slow: Vec<_> = (kinds.iter().filter(|m| may_hang(m)))
            .map(|m| m.path.as_str())
            .collect();
        assert_eq!(
            slow,
            ["/tmp/.mount_clientIODFIb", "/snap/lxd/2", "/mnt/my files"]
        );
        // A container's root is an overlay; space kept for root doesn't count as free.
        let root = mounts("overlay 1000 855 45 95% /\n", &mounted("/ overlay\n"));
        assert_eq!((root[0].path.as_str(), root[0].percent), ("/", 95));
    }

    #[test]
    fn a_kernel_without_memavailable() {
        let old = MEM.replace("MemAvailable:    1730872 kB\n", "");
        let free = 637632 + 3956 + 1294360 + 63476 - 36544;
        let m = memory(&old).expect("memory");
        assert_eq!((m.used, m.estimate), ((2776428 - free) * 1024, true));
    }

    #[test]
    fn rates_survive_a_restart_and_changing_interfaces() {
        let at = |total, idle| Cpu { total, idle };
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
        let before = [i("eth0", 100, 100), i("eth1", 900, 5), i("docker0", 0, 0)];
        let now = [
            i("eth0", 150, 130),
            i("eth1", 10, 9),
            i("eth2", 7777, 7777),
            i("docker0", 500, 50),
        ];
        let route = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            traffic(&before, &now, &route(&["eth0"])),
            [i("eth0", 50, 30)]
        );
        assert_eq!(
            traffic(&before, &now, &route(&["eth1"])),
            [],
            "the counter went back"
        );
        assert_eq!(traffic(&before, &now, &route(&["eth2"])), [], "new");
        assert_eq!(
            traffic(&before, &now, &[]),
            [],
            "the one with the most traffic so far is new"
        );
        let now = [i("eth0", 150, 130), i("docker0", 170, 50)];
        assert_eq!(traffic(&before, &now, &[]), [i("eth0", 50, 30)]);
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
        // 200 ticks of two CPUs: 100 ticks passed.
        let got = busiest(
            &[p(1, 0, 10, 5), p(2, 0, 0, 1), p(3, 0, 90, 1)],
            vec![
                p(1, 0, 60, 5),
                p(2, 0, 150, 1),
                p(3, 77, 95, 9),
                p(4, 80, 0, 8),
            ],
            200,
            Some(2),
            3,
        );
        let got: Vec<_> = got.iter().map(|b| (b.process.pid, b.cpu)).collect();
        // Pid 3 is another process now: what it used before is not known.
        assert_eq!(got, [(2, Some(1.5)), (1, Some(0.5)), (3, None)]);
        for (passed, cpus) in [(0, Some(2)), (200, None), (200, Some(0)), (0, None)] {
            let got = busiest(&[p(1, 0, 10, 5)], vec![p(1, 0, 60, 5)], passed, cpus, 9);
            assert_eq!(got[0].cpu, None, "{passed} {cpus:?}");
        }
    }

    /// Any user of the host picks a process name of 15 bytes: it hides that process, never another one.
    #[test]
    fn a_name_with_a_line_break_hides_only_itself() {
        for name in [
            "x\nMYXMON1 END",
            "x\n9 (init) S 1",
            "\n",
            ") S 1 2 3",
            "x) \n1 (y",
        ] {
            let own = PS.lines().next().expect("line").replace("systemd", name);
            let all = processes(&format!("{own}\n{PS}"));
            let real: Vec<_> = all.iter().filter(|p| p.name == "systemd").collect();
            assert_eq!(real.len(), 1, "{name:?}");
            assert!(all.len() <= 3, "{name:?}");
        }
    }

    /// Hostile and cut text: any prefix, any byte changed. Nothing panics, nothing grows past its cap.
    #[test]
    fn broken_text_is_left_out() {
        let kinds = mounted(MOUNTS);
        let read = |t: &str| {
            let _ = (cpu(t), memory(t), load(t), uptime(t));
            assert!(interfaces(t).len() <= MAX_INTERFACES && mounts(t, &kinds).len() <= MAX_MOUNTS);
            assert!(default_routes(t).len() <= 4 && mounted(t).len() <= MAX_MOUNTED);
            assert!(processes(t).len() <= MAX_PROCESSES);
        };
        for text in [
            CPU,
            MEM,
            NET,
            ROUTE,
            DF,
            MOUNTS,
            PS,
            "504518.97 1006822.13\n",
        ] {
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
        read(&format!("cpu {max} {max} {max} {max} {max}"));
        read(&format!(
            "MemTotal: {max} kB\nMemFree: {max} kB\nBuffers: {max} kB\n"
        ));
        read(&format!("/dev/a {max} {max} {max} 255% /\n"));
        read(&format!("{max}.99"));
        assert_eq!(load("nan inf 1"), None);
        let line = |i: usize| format!("{i} (x) S 0 1 1 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 5 0 1 0\n");
        let many: String = (0..MAX_PROCESSES + 9).map(line).collect();
        assert_eq!(processes(&many).len(), MAX_PROCESSES);
        let many: String = (0..MAX_INTERFACES + 1)
            .map(|i| format!("e{i}: 1 1 1 1 1 1 1 1 1\n"))
            .collect();
        assert_eq!(interfaces(&many).len(), MAX_INTERFACES);
    }

    #[test]
    fn names_are_safe_to_draw() {
        let bad = format!("a\u{202E}\u{1b}[31m{}", "x".repeat(5000));
        let safe = |s: &str, most| {
            s.starts_with("a\u{FFFD}\u{FFFD}[31mx") && s.chars().count() == most + 1
        };
        assert!(safe(
            &processes(&PS.replace("systemd", &bad))[0].name,
            MAX_NAME
        ));
        assert!(safe(
            &interfaces(&NET.replace("eth0", &bad))[0].name,
            MAX_NAME
        ));
        assert!(safe(
            &default_routes(&ROUTE.replace("eth0", &bad))[0],
            MAX_NAME
        ));
        let disk = &mounts(
            &format!("{bad} 1000 855 45 95% /{bad}\n"),
            &mounted(&format!("/{bad} ext4\n")),
        )[0];
        assert!(safe(&disk.source, MAX_PATH) && safe(&disk.path[1..], MAX_PATH - 1));
        assert_eq!(clean("ok \u{1b}[31m\u{202E}x"), "ok \u{FFFD}[31m\u{FFFD}x");
        assert_eq!(clean(&"\u{44f}".repeat(100)).chars().count(), MAX_NAME + 1);
        assert_eq!(clean("sshd"), "sshd");
    }
}
