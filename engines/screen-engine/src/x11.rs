//! The screen and the desk of an X server on this computer.

use std::net::SocketAddr;
use std::time::SystemTime;

use myxterm_screen::input::{Held, Rules};
use myxterm_screen::x11::{self, Screen, Seat, XDesk};
use myxterm_screen::{Hand, Monitor, Source, linux};
use myxterm_screen_share::pipe::Ours;

use crate::system::System;

pub struct X11 {
    seat: Seat,
}

impl X11 {
    /// `app`: MyXterm's process. Its windows are never in the picture.
    pub fn new(app: u32) -> X11 {
        X11 {
            seat: Seat::new(app),
        }
    }
}

impl System for X11 {
    fn monitors(&self) -> Vec<Monitor> {
        x11::monitors()
    }

    fn source(&self, monitor: &Monitor) -> Box<dyn Source> {
        Box::new(Screen::new(monitor.clone(), self.seat.clone()))
    }

    fn hand(&self, monitor: &Monitor) -> Box<dyn Hand> {
        Box::new(Rules::new(XDesk::new(self.seat.clone()), monitor.clone()))
    }

    fn ours(&self, ours: Ours) {
        self.seat.ours(&ours.processes);
    }

    fn program(&self, at: SocketAddr, _: SystemTime) -> Option<String> {
        // The open socket itself is looked for, so it can't be a program that came later.
        linux::program_at(at)
    }

    fn release(&self, held: &Held) {
        let Some(m) = x11::monitors().into_iter().find(|m| m.first) else {
            return;
        };
        drop(Rules::holding(XDesk::new(self.seat.clone()), m, held));
    }
}
