//! Windows' own screen and desk.

use std::net::SocketAddr;
use std::time::SystemTime;

use myxterm_screen::input::{Held, Rules};
use myxterm_screen::win::{self, Screen, WinDesk};
use myxterm_screen::{Hand, Monitor, Source};
use myxterm_screen_share::pipe::Ours;

use crate::system::{System, Wake};

#[derive(Default)]
pub struct Windows {
    ours: win::Ours,
}

impl System for Windows {
    fn monitors(&self) -> Vec<Monitor> {
        win::monitors()
    }

    fn source(&self, monitor: &Monitor) -> Box<dyn Source> {
        Box::new(Screen::new(monitor.clone()))
    }

    fn hand(&self, monitor: &Monitor, wake: Wake) -> Option<Box<dyn Hand>> {
        let desk = WinDesk::for_guest(self.ours.clone(), wake)?;
        Some(Box::new(Rules::new(desk, monitor.clone())))
    }

    fn ours(&self, ours: Ours) {
        // A window number that doesn't fit isn't one.
        let windows = ours.windows.iter().filter_map(|w| isize::try_from(*w).ok());
        self.ours.set(ours.processes, windows.collect());
    }

    fn program(&self, at: SocketAddr, then: SystemTime) -> Option<String> {
        win::program_at(at, then)
    }

    fn release(&self, held: &Held) {
        let Some(m) = win::monitors().into_iter().find(|m| m.first) else {
            return;
        };
        drop(Rules::holding(WinDesk::new(self.ours.clone()), m, held));
    }
}
