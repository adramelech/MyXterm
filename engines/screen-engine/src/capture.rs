//! The thread that looks at the screen. It looks only while somebody is in and may see something; otherwise it sleeps
//! and holds nothing of the graphics driver.

use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use myxterm_screen::{Away, Monitor, Picture, Source};

use crate::keeper::Word;
use crate::shown::{Shared, lock};
use crate::system::Sys;

/// The longest wait for a change, and so the longest until the thread sees that it isn't wanted any more.
const WAIT: Duration = Duration::from_millis(500);
/// Between two tries while there is nothing to see: the screen is locked, or changes its size.
const AGAIN: Duration = Duration::from_millis(250);
/// Between two pictures: 30 a second at most.
const PACE: Duration = Duration::from_millis(33);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Do {
    Rest,
    Look,
    End,
}

pub struct Capture(Arc<(Mutex<Do>, Condvar)>);

impl Capture {
    pub fn start(
        system: Sys,
        monitor: Monitor,
        shown: Shared,
        to: SyncSender<Word>,
    ) -> std::io::Result<Capture> {
        let what = Arc::new((Mutex::new(Do::Rest), Condvar::new()));
        let here = Arc::clone(&what);
        std::thread::Builder::new()
            .name("capture".into())
            .spawn(move || run(&here, &system, monitor, &shown, &to))?;
        Ok(Capture(what))
    }

    fn set(&self, what: Do) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = what;
        self.0.1.notify_all();
    }

    pub fn look(&self, on: bool) {
        self.set(if on { Do::Look } else { Do::Rest });
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.set(Do::End);
    }
}

/// The monitor that was chosen, as it is now. Never another one: nobody said that it may be seen (code review C2).
fn find(system: &Sys, was: &Monitor) -> Now {
    let all = system.monitors();
    match all.iter().find(|m| was.is(m)) {
        Some(m) => Now::There(m.clone()),
        // For a moment, while the system arranges them anew.
        None if all.is_empty() => Now::Nothing,
        None => Now::Gone,
    }
}

enum Now {
    There(Monitor),
    Nothing,
    Gone,
}

fn run(
    what: &(Mutex<Do>, Condvar),
    system: &Sys,
    mut monitor: Monitor,
    shown: &Shared,
    to: &SyncSender<Word>,
) {
    let mut open: Option<(Box<dyn Source>, Picture)> = None;
    let mut told: Option<Away> = None;
    loop {
        {
            let mut now = what.0.lock().unwrap_or_else(PoisonError::into_inner);
            while *now == Do::Rest {
                open = None;
                now = what.1.wait(now).unwrap_or_else(PoisonError::into_inner);
            }
            if *now == Do::End {
                return;
            }
        }
        let began = Instant::now();
        if open.is_none() {
            let Some(p) = Picture::new(monitor.width, monitor.height) else {
                let _ = to.send(Word::NoScreen);
                return;
            };
            open = Some((system.source(&monitor), p));
        }
        let Some((source, p)) = &mut open else { return };
        let away = match source.next(WAIT, p) {
            Ok(new) => {
                let mut s = lock(shown);
                if new || s.stale() {
                    s.publish(p);
                }
                None
            }
            Err(Away::Changed) => {
                open = None;
                let m = match find(system, &monitor) {
                    Now::There(m) => m,
                    Now::Gone => {
                        let _ = to.send(Word::NoScreen);
                        return;
                    }
                    Now::Nothing => {
                        if told != Some(Away::Changed) {
                            told = Some(Away::Changed);
                            let _ = to.send(Word::Away(told));
                        }
                        std::thread::sleep(WAIT);
                        continue;
                    }
                };
                if m != monitor {
                    if (m.width, m.height) != (monitor.width, monitor.height) {
                        lock(shown).resize(m.width, m.height);
                    }
                    monitor = m;
                    let _ = to.send(Word::Moved(monitor.clone()));
                } else {
                    std::thread::sleep(AGAIN);
                }
                continue;
            }
            Err(away) => {
                std::thread::sleep(AGAIN);
                Some(away)
            }
        };
        if away != told {
            told = away;
            let _ = to.send(Word::Away(away));
        }
        std::thread::sleep(PACE.saturating_sub(began.elapsed()));
    }
}
