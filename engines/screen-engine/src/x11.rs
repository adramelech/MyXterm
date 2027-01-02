//! The screen and the desk of an X server on this computer.

use std::net::SocketAddr;
use std::time::SystemTime;

use myxterm_screen::input::{Held, Rules};
use myxterm_screen::x11::{self, Screen, Seat, XDesk};
use myxterm_screen::{Hand, Monitor, Source, linux};
use myxterm_screen_share::pipe::Ours;

use crate::system::{System, Wake};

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

    /// Nobody looks out for the person here yet: no package for Linux has this helper.
    fn hand(&self, monitor: &Monitor, _: Wake) -> Option<Box<dyn Hand>> {
        let desk = XDesk::new(self.seat.clone());
        Some(Box::new(Rules::new(desk, monitor.clone())))
    }

    fn ours(&self, ours: Ours) {
        self.seat.ours(&ours.processes);
    }

    fn program(&self, at: SocketAddr, _: SystemTime) -> Option<String> {
        // The open socket itself is looked for, so it can't be a program that came later.
        linux::program_at(at)
    }

    fn knows_lock(&self) -> bool {
        self.seat.knows_lock()
    }

    fn release(&self, held: &Held) {
        // Keys need no monitor.
        let m = (x11::monitors().into_iter())
            .find(|m| m.first)
            .unwrap_or(Monitor {
                id: 0,
                device: String::new(),
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                first: true,
            });
        // The list is what the app heard last. The server knows what the helper that died pressed after that: its keys
        // stay down and repeat until somebody lets go of them. What the person holds at this moment goes up, too.
        let mut desk = XDesk::new(self.seat.clone());
        let mut held = held.clone();
        held.buttons |= desk.buttons_down();
        drop(Rules::holding(desk, m, &held));
        XDesk::new(self.seat.clone()).keys_up();
    }
}
