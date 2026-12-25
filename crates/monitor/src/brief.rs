//! One line of figures for the status bar, and when it may show them. Both are the same on every platform: the views
//! only turn the numbers into text.

use crate::model::Figures;
use crate::proc::{Memory, Mount};

/// The newest answer, cut down to what fits into one line. `None`: not known (yet).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Brief {
    /// All CPUs together, 0 to 1.
    pub cpu: Option<f32>,
    pub load: Option<[f32; 3]>,
    pub memory: Option<Memory>,
    /// The fullest one.
    pub disk: Option<Mount>,
    /// Received and sent bytes per second, all interfaces together.
    pub net: Option<(f64, f64)>,
}

impl Brief {
    pub fn of(f: &Figures, disks: Option<&[Mount]>) -> Brief {
        // The root comes first in the list, so among equals it is the one that is named.
        let fullest = |a: &'_ Mount, b: &Mount| b.percent > a.percent;
        let disk = disks
            .into_iter()
            .flatten()
            .fold(None, |best, m| match best {
                Some(b) if !fullest(b, m) => Some(b),
                _ => Some(m),
            });
        Brief {
            cpu: f.cpu,
            load: f.load,
            memory: f.memory.filter(|m| m.total > 0),
            disk: disk.cloned(),
            net: (!f.net.is_empty())
                .then(|| (f.net.iter()).fold((0.0, 0.0), |(down, up), n| (down + n.1, up + n.2))),
        }
    }
}

/// Which answers a one-line read-out may show (TAB_LOOK_R1 M10). `K` says whose text stands beside the figures: the
/// terminal and the monitor of its connection. Only an answer that came since the read-out was pointed there is
/// shown, so neither another host's figures nor old ones of the same host.
#[derive(Debug)]
pub struct Readout<K> {
    at: Option<K>,
    brief: Option<Brief>,
}

impl<K> Default for Readout<K> {
    fn default() -> Self {
        Readout {
            at: None,
            brief: None,
        }
    }
}

impl<K: PartialEq> Readout<K> {
    /// Each draw says what it stands beside; `None` = nothing whose figures may be shown.
    pub fn point_at(&mut self, at: Option<K>) {
        if self.at != at {
            self.at = at;
            self.brief = None;
        }
    }

    pub fn at(&self) -> Option<&K> {
        self.at.as_ref()
    }

    /// An answer of the monitor it is pointed at, while that one runs.
    pub fn answer(&mut self, brief: Brief) {
        if self.at.is_some() {
            self.brief = Some(brief);
        }
    }

    /// The monitor doesn't run (now): what it said before is old.
    pub fn forget(&mut self) {
        self.brief = None;
    }

    pub fn brief(&self) -> Option<&Brief> {
        self.brief.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(path: &str, percent: u8) -> Mount {
        Mount {
            source: "/dev/x".into(),
            path: path.into(),
            total: 100,
            used: percent.into(),
            percent,
        }
    }

    #[test]
    fn the_fullest_disk_and_the_sum_of_the_interfaces() {
        let f = Figures {
            cpu: Some(0.5),
            net: vec![("a".into(), 1.0, 2.0), ("b".into(), 10.0, 20.0)],
            memory: Some(Memory::default()),
            ..Figures::default()
        };
        let disks = [mount("/", 80), mount("/var", 91), mount("/srv", 91)];
        let b = Brief::of(&f, Some(&disks));
        assert_eq!((b.cpu, b.net), (Some(0.5), Some((11.0, 22.0))));
        assert_eq!(b.disk.expect("disk").path, "/var");
        assert_eq!(b.memory, None, "a total of nothing is no figure");
        let disks = [mount("/", 80), mount("/var", 80)];
        assert_eq!(
            Brief::of(&f, Some(&disks)).disk.expect("disk").path,
            "/",
            "the root among equals"
        );
        assert_eq!(Brief::of(&Figures::default(), None), Brief::default());
        assert_eq!(Brief::of(&Figures::default(), Some(&[])), Brief::default());
    }

    #[test]
    fn only_answers_since_it_was_pointed_there() {
        let of = |cpu| Brief {
            cpu: Some(cpu),
            ..Brief::default()
        };
        let mut r = Readout::default();
        r.answer(of(0.1));
        assert_eq!(r.brief(), None, "pointed at nothing");
        r.point_at(Some(1));
        r.answer(of(0.1));
        r.point_at(Some(1));
        assert_eq!(r.brief(), Some(&of(0.1)), "the same one, drawn again");
        r.point_at(Some(2));
        assert_eq!(r.brief(), None);
        r.point_at(Some(1));
        assert_eq!(r.brief(), None, "back: the old figure stays away");
        r.answer(of(0.2));
        r.forget();
        assert_eq!((r.brief(), r.at()), (None, Some(&1)));
        r.answer(of(0.3));
        r.point_at(None);
        assert_eq!((r.brief(), r.at()), (None, None));
    }
}
