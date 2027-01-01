//! From answers to figures: what the panel shows, and the last minutes of the lines it draws.

use crate::proc::{self, Busy, Cpu, Interface, Memory, Process};
use crate::script::PROCESS_BYTES;
use std::collections::VecDeque;

/// Points kept per line (five minutes at one every two seconds).
pub const POINTS: usize = 150;

/// One moment of the drawn lines. `None` in the list of points: nothing is known there (a pause), so no line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub cpu: f32,
    /// Bytes per second.
    pub received: f64,
    pub sent: f64,
}

/// The newest sample.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Figures {
    /// `None` until there are two samples to compare.
    pub cpu: Option<f32>,
    pub load: Option<[f32; 3]>,
    pub uptime_secs: Option<u64>,
    pub memory: Option<Memory>,
    /// Name, received and sent bytes per second.
    pub net: Vec<(String, f64, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Limits {
    pub cpus: Option<usize>,
    /// A container's own limits; the figures are the whole host's.
    pub memory: Option<u64>,
    pub cpu: Option<f32>,
    /// `nvidia-smi` is there.
    pub cards: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Processes {
    Busiest(Vec<Busy>),
    /// The list was cut, so the busiest may be missing from it.
    TooMany,
}

#[derive(Default)]
pub struct Model {
    pub figures: Figures,
    pub limits: Limits,
    pub points: VecDeque<Option<Point>>,
    cpu: Option<Cpu>,
    /// Hundredths of a second, and the counters then.
    net: Option<(u64, Vec<Interface>)>,
    processes: Option<(Cpu, Vec<Process>)>,
}

impl Model {
    /// The answer to `Ask::Sample`. False when it isn't one.
    pub fn sample(&mut self, text: &str) -> bool {
        let mut part = "";
        let mut parts: [(&str, String); 3] = [
            ("mem", String::new()),
            ("net", String::new()),
            ("route", String::new()),
        ];
        let mut top = Vec::new();
        for l in text.lines() {
            if let Some(name) = l.strip_prefix("MYXMON1 ") {
                part = name;
            } else if part.is_empty() {
                top.push(l);
            } else if let Some((_, p)) = parts.iter_mut().find(|(n, _)| *n == part) {
                p.push_str(l);
                p.push('\n');
            }
        }
        let [(_, mem), (_, net), (_, route)] = parts;
        let line = |i: usize| top.get(i).copied().unwrap_or_default();
        let (cpu, memory) = (proc::cpu(line(0)), proc::memory(&mem));
        if cpu.is_none() && memory.is_none() {
            return false;
        }
        let up = proc::uptime(line(2));
        let now = proc::interfaces(&net);
        let rates: Vec<(String, f64, f64)> = match (&self.net, up) {
            (Some((then, before)), Some(up)) if up > *then => {
                let secs = (up - then) as f64 / 100.0;
                proc::traffic(before, &now, &proc::default_routes(&route))
                    .into_iter()
                    .map(|i| {
                        let rate = |b: u64| b as f64 / secs;
                        (i.name, rate(i.received), rate(i.sent))
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        self.figures = Figures {
            cpu: cpu.and_then(|c| c.busy_since(self.cpu.as_ref()?)),
            load: proc::load(line(1)),
            uptime_secs: up.map(|u| u / 100),
            memory,
            net: rates,
        };
        if let Some(busy) = self.figures.cpu {
            let f = &self.figures;
            self.push(Some(Point {
                cpu: busy,
                received: f.net.iter().map(|n| n.1).sum(),
                sent: f.net.iter().map(|n| n.2).sum(),
            }));
        }
        self.cpu = cpu;
        self.net = up.map(|u| (u, now));
        true
    }

    fn push(&mut self, p: Option<Point>) {
        if p.is_none() && self.points.back().is_none_or(Option::is_none) {
            return;
        }
        self.points.push_back(p);
        while self.points.len() > POINTS {
            self.points.pop_front();
        }
    }

    /// Sampling stopped for a while: the next sample compares with nothing, and the lines have a gap.
    pub fn pause(&mut self) {
        self.push(None);
        (self.cpu, self.net, self.processes) = (None, None, None);
    }

    /// The answer to `Ask::Limits`.
    pub fn limits(&mut self, text: &str) {
        let mut l = text.lines();
        let mut next = || l.next().unwrap_or_default();
        let cpus = next()
            .trim()
            .parse()
            .ok()
            .filter(|n| (1..=65536).contains(n));
        // "max", nothing, or a number.
        let memory = next().trim().parse().ok();
        let mut quota = next()
            .split_ascii_whitespace()
            .map_while(|n| n.parse::<f32>().ok());
        let cpu = quota.next().zip(quota.next()).map(|(q, period)| q / period);
        let cards = next().trim() == "cards";
        self.limits = Limits {
            cpus,
            memory,
            cpu: cpu.filter(|c| c.is_finite() && *c > 0.0),
            cards,
        };
    }

    /// The answer to `Ask::Processes`; `None` when it isn't one.
    pub fn processes(&mut self, text: &str, n: usize) -> Option<Processes> {
        let (first, rest) = text.split_once('\n')?;
        let cpu = proc::cpu(first)?;
        let now = proc::processes(rest);
        if rest.len() >= PROCESS_BYTES || now.len() >= proc::MAX_PROCESSES {
            self.processes = None;
            return Some(Processes::TooMany);
        }
        let before = self.processes.take();
        let passed = before
            .as_ref()
            .map_or(0, |(c, _)| cpu.total.saturating_sub(c.total));
        self.processes = Some((cpu, now.clone()));
        let before = before.map(|(_, p)| p).unwrap_or_default();
        Some(Processes::Busiest(proc::busiest(
            &before,
            now,
            passed,
            self.limits.cpus,
            n,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::tests::{CPU, MEM, NET, PS, ROUTE};

    fn sample(cpu: &str, up: &str, net: &str) -> String {
        format!(
            "{cpu}\n0.10 0.20 0.30 1/442 63366\n{up} 1.00\nMYXMON1 mem\n{MEM}MYXMON1 net\n{net}MYXMON1 route\n{ROUTE}"
        )
    }

    #[test]
    fn two_samples_give_rates_and_a_pause_breaks_the_line() {
        let mut m = Model::default();
        assert!(m.sample(&sample(CPU, "504518.97", NET)));
        assert_eq!(
            (m.figures.cpu, m.figures.net.len(), m.points.len()),
            (None, 0, 0)
        );
        assert_eq!(m.figures.uptime_secs, Some(504518));
        assert_eq!(m.figures.memory.expect("memory").total, 2776428 * 1024);
        // Four seconds later by the host's clock.
        let cpu = CPU
            .replace("72770", "73270")
            .replace("100682212", "100683712");
        let net = NET
            .replace("527737507", "527741507")
            .replace("31908744", "31908944");
        assert!(m.sample(&sample(&cpu, "504522.97", &net)));
        assert_eq!(m.figures.cpu, Some(0.25));
        assert_eq!(m.figures.net, [("eth0".to_string(), 1000.0, 50.0)]);
        assert_eq!(m.points.len(), 1);
        m.pause();
        m.pause();
        assert!(m.sample(&sample(&cpu, "504599.97", &net)));
        assert_eq!(
            (m.figures.cpu, m.figures.net.len()),
            (None, 0),
            "nothing to compare with"
        );
        assert_eq!(m.points.iter().filter(|p| p.is_none()).count(), 1);
        for i in 0..400u64 {
            let cpu = format!("cpu {} 0 0 {}", 2_000_000_000 + i, 100);
            m.sample(&sample(&cpu, "504599.97", NET));
        }
        assert_eq!(m.points.len(), POINTS);
        assert!(!m.sample("") && !m.sample("nonsense\nMYXMON1 mem\n"));
    }

    #[test]
    fn a_container_says_its_limits() {
        let mut m = Model::default();
        m.limits("8\n2147483648\n150000 100000\n");
        assert_eq!(
            m.limits,
            Limits {
                cpus: Some(8),
                memory: Some(2 << 30),
                cpu: Some(1.5),
                cards: false,
            }
        );
        m.limits("2\nmax\nmax 100000\ncards\n");
        assert_eq!(
            m.limits,
            Limits {
                cpus: Some(2),
                memory: None,
                cpu: None,
                cards: true,
            }
        );
        for odd in ["", "0\n-1\n1 0\n", "x\n\n\n"] {
            m.limits(odd);
            assert_eq!(m.limits, Limits::default(), "{odd:?}");
        }
    }

    #[test]
    fn processes_of_a_cut_list_are_not_ranked() {
        let mut m = Model::default();
        m.limits("2\n\n\n");
        let text = |cpu: &str, ps: &str| format!("{cpu}\n{ps}");
        let first = m.processes(&text(CPU, PS), 15);
        assert!(
            matches!(&first, Some(Processes::Busiest(b)) if b.len() == 2 && b[0].cpu.is_none())
        );
        // 1000 ticks of two CPUs; systemd used 250 of the 500 of one.
        let later = text(
            &CPU.replace("72770", "73770"),
            &PS.replace(" 372 ", " 622 "),
        );
        let Some(Processes::Busiest(b)) = m.processes(&later, 1) else {
            panic!("list")
        };
        assert_eq!((b.len(), b[0].process.pid, b[0].cpu), (1, 1, Some(0.5)));
        let long = text(CPU, &PS.repeat(PROCESS_BYTES / PS.len() + 1));
        assert_eq!(m.processes(&long, 15), Some(Processes::TooMany));
        assert_eq!(m.processes("", 15), None);
    }
}
